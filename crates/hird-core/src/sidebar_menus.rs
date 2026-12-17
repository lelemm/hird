//! The sidebar's Order and Group menus as data: their copy, their order, which entries are
//! checked, and the stable action id of each choice — one descriptor every renderer paints
//! (egui from these structs, Android from their JSON), and one place that applies a choice.
//!
//! Anchors follow the ids: `menu.surface.<scope>`, `menu.header.<scope>` for the heading,
//! `menu.item.<id>` for each choice.

use serde::Serialize;

use crate::sidebar::{Grouping, Order, Ordering};

/// One entry of a flat menu.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum MenuEntry {
    /// A heading row (caption, secondary).
    Header { label: String },
    /// A choice: its stable action id, its label, whether it is checked, and a caption at its
    /// end (a shortcut).
    Item {
        id: String,
        label: String,
        checked: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        trailing: Option<String>,
        /// What it does, for its tooltip (and accessible description).
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// Space between two groups of choices (never a rule).
    Gap,
}

/// A menu: its anchor scope and its entries, in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuView {
    pub scope: &'static str,
    pub entries: Vec<MenuEntry>,
}

fn item(id: &str, label: &str, checked: bool, trailing: Option<String>) -> MenuEntry {
    MenuEntry::Item { id: id.to_owned(), label: label.to_owned(), checked, trailing, detail: None }
}

/// An order's action id: `order.last`, `order.az`, `order.za`.
pub fn order_id(o: Order) -> &'static str {
    match o {
        Order::LastMessage => "order.last",
        Order::AToZ => "order.az",
        Order::ZToA => "order.za",
    }
}

/// The Order menu (D116): the orders, then the two "keep at the top" toggles, then Show only
/// running with its key (`running_key`, the binding's label; empty for none) and Pinned always
/// visible (P610).
pub fn order_menu(o: &Ordering, running_key: &str) -> MenuView {
    let mut entries = vec![MenuEntry::Header { label: "Order".into() }];
    entries.extend(Order::ALL.iter().map(|c| item(order_id(*c), c.label(), o.order == *c, None)));
    entries.push(MenuEntry::Gap);
    entries.push(item("order.unseen", "Keep unseen finished threads at the top", o.unseen_first, None));
    entries.push(item("order.needs", "Keep threads that need you at the top", o.needs_first, None));
    entries.push(MenuEntry::Gap);
    // The command's own name and explanation (the Commander's), with its binding.
    let running = crate::commands::def_of(crate::commands::Cmd::RunningOnly);
    entries.push(MenuEntry::Item {
        id: "order.running".into(),
        label: running.name.to_owned(),
        checked: o.running_only,
        trailing: (!running_key.is_empty()).then(|| running_key.to_owned()),
        detail: Some(running.explain.to_owned()),
    });
    let pinned = crate::commands::def_of(crate::commands::Cmd::PinnedVisible);
    entries.push(MenuEntry::Item {
        id: "order.pinned".into(),
        label: pinned.name.to_owned(),
        checked: o.pinned_visible,
        trailing: None,
        detail: Some(pinned.explain.to_owned()),
    });
    MenuView { scope: "sidebar.order", entries }
}

/// The Group menu: the three levels and Tag (which stands alone), then Show dismissed and Show
/// older.
pub fn group_menu(g: &Grouping) -> MenuView {
    MenuView {
        scope: "sidebar.group",
        entries: vec![
            MenuEntry::Header { label: "Group by".into() },
            // In the grouping's own order: Project › Machine › Worktree (cross-machine-projects).
            item("group.project", "Project", g.project, None),
            item("group.machine", "Machine", g.machine, None),
            item("group.worktree", "Worktree", g.worktree, None),
            MenuEntry::Item {
                id: "group.tag".into(),
                label: "Tag".into(),
                checked: g.tag,
                trailing: None,
                detail: Some("One section per tag, then threads with no tag. Turns the other groupings off.".into()),
            },
            MenuEntry::Gap,
            item("group.dismissed", "Show dismissed", g.show_dismissed, None),
            item("group.older", "Show older", g.show_older, None),
        ],
    }
}

/// Applies the Order menu's choice `id`: an order is chosen, a toggle flips. Whether `id` was
/// one of its choices.
pub fn apply_order(o: &mut Ordering, id: &str) -> bool {
    if let Some(c) = Order::ALL.iter().find(|c| order_id(**c) == id) {
        o.order = *c;
        return true;
    }
    match id {
        "order.unseen" => o.unseen_first = !o.unseen_first,
        "order.needs" => o.needs_first = !o.needs_first,
        "order.running" => o.running_only = !o.running_only,
        "order.pinned" => o.pinned_visible = !o.pinned_visible,
        _ => return false,
    }
    true
}

/// Applies the Group menu's choice `id` (each flips). Whether `id` was one of its choices.
pub fn apply_group(g: &mut Grouping, id: &str) -> bool {
    match id {
        "group.machine" => g.toggle(crate::sidebar::Level::Machine),
        "group.project" => g.toggle(crate::sidebar::Level::Project),
        "group.worktree" => g.toggle(crate::sidebar::Level::Worktree),
        "group.tag" => g.toggle(crate::sidebar::Level::Tag),
        "group.dismissed" => g.show_dismissed = !g.show_dismissed,
        "group.older" => g.show_older = !g.show_older,
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_order_menu_checks_the_current_choices_and_applies_them_by_id() {
        let mut o = Ordering::default();
        let m = order_menu(&o, "Ctrl+Shift+R");
        assert_eq!(m.scope, "sidebar.order");
        assert_eq!(m.entries[0], MenuEntry::Header { label: "Order".into() });
        let ids: Vec<(&str, bool)> = m.entries.iter().filter_map(|e| match e {
            MenuEntry::Item { id, checked, .. } => Some((id.as_str(), *checked)),
            _ => None,
        }).collect();
        assert_eq!(ids, [("order.last", true), ("order.az", false), ("order.za", false), ("order.unseen", true), ("order.needs", true), ("order.running", false), ("order.pinned", false)]);
        assert!(matches!(&m.entries[m.entries.len() - 2], MenuEntry::Item { label, trailing: Some(k), detail: Some(d), .. } if label == "Show only running" && k == "Ctrl+Shift+R" && !d.is_empty()));
        assert!(matches!(m.entries.last(), Some(MenuEntry::Item { label, trailing: None, detail: Some(d), .. }) if label == "Pinned always visible" && !d.is_empty()));
        assert!(apply_order(&mut o, "order.az") && o.order == Order::AToZ);
        assert!(apply_order(&mut o, "order.running") && o.running_only);
        assert!(apply_order(&mut o, "order.pinned") && o.pinned_visible);
        assert!(matches!(order_menu(&o, "").entries.last(), Some(MenuEntry::Item { id, checked: true, .. }) if id == "order.pinned"));
        assert!(!apply_order(&mut o, "group.machine"));
        let json = serde_json::to_value(&m).expect("serializes");
        assert_eq!(json["entries"][1]["type"], "item");
        assert_eq!(json["entries"][1]["id"], "order.last");
    }

    #[test]
    fn older_filter_defaults_off_and_round_trips_as_a_grouping_preference() {
        use crate::prefs::{UiPrefs, keys};
        let mut prefs = UiPrefs::default();
        prefs.load(keys::GROUPING, &serde_json::json!({"showDismissed": true}));
        assert!(!prefs.grouping.show_older);
        apply_group(&mut prefs.grouping, "group.older");
        let mut restored = UiPrefs::default();
        restored.load(keys::GROUPING, &prefs.value(keys::GROUPING));
        assert_eq!(restored.grouping, prefs.grouping);
    }

    #[test]
    fn the_group_menu_flips_each_level() {
        let mut g = Grouping::default();
        let m = group_menu(&g);
        assert_eq!(m.entries[0], MenuEntry::Header { label: "Group by".into() });
        assert!(apply_group(&mut g, "group.worktree") && g.worktree);
        assert!(apply_group(&mut g, "group.dismissed") && g.show_dismissed);
        assert!(!g.show_older);
        assert!(apply_group(&mut g, "group.older") && g.show_older);
        assert!(apply_group(&mut g, "group.older") && !g.show_older);
        assert!(!apply_group(&mut g, "order.az"));
    }

    #[test]
    fn grouping_by_tag_stands_alone() {
        let mut g = Grouping::default();
        assert!(apply_group(&mut g, "group.tag") && g.tag);
        assert!(!g.machine && !g.project && !g.worktree);
        assert!(matches!(group_menu(&g).entries.iter().find(|e| matches!(e, MenuEntry::Item { id, .. } if id == "group.tag")),
            Some(MenuEntry::Item { checked: true, .. })));
        assert!(apply_group(&mut g, "group.project") && g.project && !g.tag);
        assert!(apply_group(&mut g, "group.tag") && g.tag && !g.project);
        assert!(apply_group(&mut g, "group.tag") && !g.tag && !g.any());
    }

    #[test]
    fn a_stored_tag_grouping_clears_the_other_levels() {
        use crate::prefs::{UiPrefs, keys};
        let mut prefs = UiPrefs::default();
        prefs.load(keys::GROUPING, &serde_json::json!({ "machine": true, "project": true, "tag": true }));
        assert!(prefs.grouping.tag && !prefs.grouping.machine && !prefs.grouping.project);
        let mut restored = UiPrefs::default();
        restored.load(keys::GROUPING, &prefs.value(keys::GROUPING));
        assert_eq!(restored.grouping, prefs.grouping);
    }
}
