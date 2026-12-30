//! The sidebar: a flat list under sticky G1 headers (no tree), virtualised; every item a row
//! whose content starts at x = 20 (the UX refresh's shell spec, §2).

use crate::anchors::PopupSurface as _;
use crate::view_controller::sidebar_view;
use egui::{self, Rect, Sense, pos2, vec2};
use hird_core::attention::{AttentionMap, Mark};
use hird_core::commands::Cmd;
use hird_core::design::{Interaction, control, icon, radius, row, space, text};
use hird_core::sidebar::{FooterAction, HUB_HEADING, NeedsCycle, SETTINGS_LABEL, STATUS_LABEL, Section, SectionKind, USAGE_HEADING, footer_actions, footer_targets, hub_footer, sections};
use hird_core::sidebar_discovery::{self, OlderLine, OlderScope};
use hird_core::thread_menu::{MenuAction, MenuEntry, thread_menu};
use hird_core::state::Selection;
use hird_core::ThreadKey;

use crate::app::{Action, Menu, HirdApp};
use crate::ux::{self, Painted};
use crate::ux_side::{self, Entry, MenuRow};

/// A thread row without a meta line, and with one.
const ROW: f32 = row::ONE;
const ROW2: f32 = row::TWO;
/// A group header, and the space above every header but the first.
const HEAD: f32 = row::ONE;
const HEAD_GAP: f32 = space::S;
/// The most of the list's height the Pinned band takes when it is always visible (P610).
const PINNED_SHARE: f32 = 0.4;
/// A row's inset from the panel's edges.
const INSET: f32 = row::INSET;

use crate::sidebar_cache::{CachedPaneLayout, LineSlot};


fn older_line(ui: &egui::Ui, app: &mut HirdApp, section: &Section, scope: &OlderScope, line: &OlderLine, rect: Rect, actions: &mut Vec<Action>) {
    let p = app.p;
    let anchor = format!("sidebar.group.{}.older", section.id);
    let a = ux::anatomy(rect, true, 0);
    match line {
        OlderLine::Fetch => {
            let label = sidebar_discovery::older_fetch_label(&app.client.state, scope);
            let anchor = format!("{anchor}.fetch");
            let hit = Rect::from_min_size(pos2(a.text_x - control::PAD_X_SMALL, rect.top()),
                vec2(ux_side::small_size(ui, label).x, ROW));
            let reason = sidebar_discovery::older_unavailable(&app.client.state, scope);
            let clicked = older_button(ui, &p, &anchor, label, hit, reason);
            if clicked {
                app.client.fetch_sidebar_older(scope.clone());
            }
        }
        OlderLine::Status(message, failed) => {
            let mark = if *failed { Mark::Failed } else { Mark::Idle };
            ux::paint_mark(ui.painter(), &p, a.lead.center(), mark, None);
            let galley = ux_side::elided(ui, message, &ux::font(text::CAPTION), p.text2, a.right - a.text_x);
            let at = pos2(a.text_x, rect.center().y - galley.size().y / 2.0);
            let bounds = Rect::from_min_size(at, galley.size());
            ui.painter().galley(at, galley, p.text2);
            let response = ui.interact(rect, egui::Id::unique((&anchor, "status")), Sense::hover())
                .on_hover_text(message);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, message));
            ux_side::record_visible(ui, format!("{anchor}.status"),
                ux_side::passive(Painted { visual: rect, hit: rect, text: Some(bounds) }));
        }
        OlderLine::Result(key, title) => {
            let anchor = format!("{anchor}.result.{key}");
            let pin = Rect::from_min_max(pos2(a.right - row::ICON_HIT, rect.top()), pos2(a.right, rect.bottom()));
            let hit = rect.with_max_x(pin.left() - space::XS);
            let resp = ui.interact(hit, egui::Id::unique(&anchor), Sense::click()).on_hover_text(title);
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
            let state = ux_side::state(&resp, &anchor);
            ux::row_back(ui.painter(), &p, hit, state);
            let galley = ux_side::elided(ui, title, &ux::font(text::UI), p.text, hit.right() - a.text_x);
            let at = pos2(a.text_x, hit.center().y - galley.size().y / 2.0);
            let label = Rect::from_min_size(at, galley.size());
            ui.painter().galley(at, galley, p.text);
            ux_side::record_visible(ui, &anchor, Painted { visual: hit, hit, text: Some(label) });
            let pin_anchor = format!("{anchor}.pin");
            let pin_response = ui.interact(pin, egui::Id::unique(&pin_anchor), Sense::click()).on_hover_text("Pin thread");
            pin_response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Pin {title}")));
            let painted = ux_side::icon_action(ui.painter(), &p, pin, ux_side::state(&pin_response, &pin_anchor), icon::PIN);
            ux_side::record_visible(ui, pin_anchor, painted);
            if (resp.clicked() || pin_response.clicked()) && app.client.admit_sidebar_older(scope, key) {
                if pin_response.clicked() {
                    app.client.set_pinned(key, true);
                } else {
                    actions.push(Action::Open(key.clone()));
                }
            }
        }
    }
}

fn older_button(ui: &egui::Ui, p: &crate::theme::Palette, anchor: &str, label: &str, hit: Rect, reason: Option<&str>) -> bool {
    let resp = ui.interact(hit, egui::Id::unique(anchor), Sense::click());
    let resp = if let Some(reason) = reason { resp.on_hover_text(reason) } else { resp };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, reason.is_none(), label));
    #[cfg(feature = "desktop")]
    if let Some(reason) = reason {
        ui.ctx().accesskit_node_builder(resp.id, |node| node.set_description(reason));
    }
    let mut state = ux_side::state(&resp, anchor);
    state.disabled = reason.is_some();
    let painted = ux_side::small_button(ui, p, hit, state, label);
    if state.focused && state.disabled {
        ux::focus_ring(ui.painter(), hit, p.focus);
    }
    ux_side::record_visible(ui, anchor, painted);
    reason.is_none() && resp.clicked()
}

pub(crate) fn window_sections(app: &HirdApp, map: &AttentionMap, now: i64) -> Vec<Section> {
    let sections = sections_for_query(app, map, now, &app.ui.search);
    let searching = !app.ui.search.trim().is_empty();
    let sections = if app.ui.platform == hird_core::input::Platform::Android {
        sections
    } else {
        hird_core::sidebar::desktop_sections(&app.client.state, app.ui.grouping, sections,
            (!searching).then_some(&app.ui.collapsed_groups))
    };
    // Search keeps the Offline heading open so its matches stay visible.
    let folded = !searching && app.ui.collapsed_groups.contains(hird_core::sidebar::OFFLINE_ID);
    hird_core::sidebar::offline_sections(&app.client.state, app.ui.grouping, sections, folded)
}

/// How many sticky headings stand above `section` (Project › Machine › Worktree).
pub(crate) fn head_depth(app: &HirdApp, section: &Section) -> usize {
    hird_core::sidebar::heading_depth(app.ui.grouping, section)
}

pub(crate) fn header_retry_target<'a>(state: &'a hird_core::state::AppState, section: &'a Section) -> Option<&'a hird_protocol::TargetId> {
    if let SectionKind::Machine(target) = &section.kind {
        return Some(target);
    }
    let header = section.header.as_ref()?;
    if header.retry && let Some(target) = &header.target {
        return Some(target);
    }
    let name = header.machine.as_deref().unwrap_or(&header.left);
    state.targets.iter().find(|t| t.entry.name.as_str() == name).map(|t| &t.entry.id)
}

/// Whether a section's menu has New Thread, without working out which machine a project's
/// draft would start on (that walks the threads; it waits for the menu, invariant 7).
pub(crate) fn offers_new_thread(app: &HirdApp, section: &Section) -> bool {
    let state = &app.client.state;
    let Some(header) = section.header.as_ref() else { return false };
    let project_wide = |key: &str| app.ui.grouping.project && !state.registrations_of_key(key).is_empty();
    match &section.kind {
        SectionKind::Project(key) => header.folder.is_some() || project_wide(key),
        SectionKind::Group => {
            let keys = section.action_keys();
            match keys.first() {
                Some(first) if keys.iter().any(|k| k.target != first.target) => header.identity.as_deref().is_some_and(project_wide),
                _ => new_thread_in_section(app, section).is_some(),
            }
        }
        _ => new_thread_in_section(app, section).is_some(),
    }
}

pub(crate) fn new_thread_in_section(app: &HirdApp, section: &Section) -> Option<Action> {
    let state = &app.client.state;
    let header = section.header.as_ref()?;
    // A project heading starts the draft on the project's default machine; a machine
    // sub-heading on that machine (cross-machine-projects).
    let at = |target: &hird_protocol::TargetId, project: Option<String>| Action::NewAt {
        target: target.clone(),
        project,
        worktree: None,
        folder: header.folder.as_ref().filter(|(t, _)| t == target).map(|(_, folder)| folder.clone()),
    };
    match &section.kind {
        SectionKind::Project(key) => {
            if let Some((target, _)) = &header.folder {
                return Some(at(target, None));
            }
            let p = hird_core::worktrees::default_registration(state, key, None)?;
            return Some(at(&p.target, Some(p.id.clone())));
        }
        SectionKind::Machine(target) => {
            let project = header.project.clone().or_else(|| {
                let key = header.identity.as_deref()?;
                state.registrations_of_key(key).into_iter().find(|p| &p.target == target).map(|p| p.id.clone())
            });
            if header.identity.is_some() && project.is_none() && header.folder.is_none() {
                return None;
            }
            return Some(at(target, project));
        }
        SectionKind::Group => {}
        _ => return None,
    }
    let keys = section.action_keys();
    let Some(first) = keys.first() else {
        // An empty group of a user project (discovery off, P428).
        let p = header.project.as_deref().and_then(|id| state.project(id))?;
        return Some(at(&p.target, Some(p.id.clone())));
    };
    if keys.iter().any(|key| key.target != first.target) {
        // One project on several machines (no machine level): its default machine.
        let p = header.identity.as_deref().filter(|_| app.ui.grouping.project)
            .and_then(|key| hird_core::worktrees::default_registration(state, key, None))?;
        return Some(at(&p.target, Some(p.id.clone())));
    }
    let project = state.project_of(first).filter(|p| {
        (app.ui.grouping.project || app.ui.grouping.worktree)
            && keys.iter().all(|key| state.project_of(key) == Some(*p))
    });
    let worktree = if app.ui.grouping.worktree && project.is_some() {
        let checkout = |key| hird_core::moving::current(state, key).and_then(|d| d.worktree);
        checkout(first).filter(|root| keys.iter().all(|key| checkout(key).as_ref() == Some(root)))
    } else {
        None
    };
    Some(Action::NewAt {
        target: first.target.clone(),
        project: project.map(|p| p.id.clone()),
        worktree,
        folder: header.folder.as_ref().map(|(_, folder)| folder.clone()),
    })
}

pub(crate) fn sections_for_query(app: &HirdApp, map: &AttentionMap, now: i64, query: &str) -> Vec<Section> {
    let open = hird_core::sidebar::Open { muted: app.ui.muted_open, archived: app.ui.archived_open };
    let sections = sections(&app.client.state, map, app.ui.grouping, app.ui.ordering, query, open, now, app.zone);
    let mut sections = sidebar_discovery::project(
        sections,
        &app.client.state,
        map,
        app.ui.grouping,
        app.ui.ordering,
        &app.ui.sidebar_discovery,
        &app.ui.collapsed_groups,
        !query.trim().is_empty(),
    );
    if query.trim().is_empty() { app.apply_startup_order(&mut sections); }
    sections
}

pub(crate) fn settled_open(app: &HirdApp, section: &Section, query: &str) -> bool {
    !query.trim().is_empty() || app.ui.settled_open.contains(&section.id)
}

pub(crate) fn settled_visible(app: &HirdApp, section: &Section, query: &str) -> bool {
    !section.collapsed && settled_open(app, section, query)
}

pub(crate) fn toggle_settled(app: &mut HirdApp, section: &Section) {
    if !app.ui.settled_open.remove(&section.id) {
        app.ui.settled_open.insert(section.id.clone());
    }
    app.ctx.request_repaint();
}

fn is_collapsible_group(section: &Section) -> bool {
    section.header.is_some() && matches!(section.kind, SectionKind::Project(_) | SectionKind::Machine(_) | SectionKind::Group | SectionKind::Pinned | SectionKind::UnplacedWorkers | SectionKind::Offline)
}

pub(crate) fn can_toggle_section(app: &HirdApp, section: &Section) -> bool {
    (app.ui.search.trim().is_empty() && is_collapsible_group(section))
        || matches!(section.kind, SectionKind::Muted | SectionKind::Archived | SectionKind::DiscoveredProjects | SectionKind::DiscoveredSessions)
}

pub(crate) fn toggle_section(app: &mut HirdApp, section: &Section) {
    match section.kind {
        SectionKind::Muted => app.ui.muted_open = !app.ui.muted_open,
        SectionKind::Archived => app.ui.archived_open = !app.ui.archived_open,
        SectionKind::DiscoveredProjects => {
            app.ui.sidebar_discovery.projects_open = !app.ui.sidebar_discovery.projects_open;
        }
        SectionKind::DiscoveredSessions => {
            app.ui.sidebar_discovery.toggle_sessions(sidebar_discovery::SESSIONS);
        }
        _ if is_collapsible_group(section) => {
            let key = hird_core::sidebar::fold_key(section);
            if !app.ui.collapsed_groups.remove(&key) {
                app.ui.collapsed_groups.insert(key);
            }
        }
        _ => return,
    }
    app.persist_prefs();
}

pub(crate) fn toggle_discovered_sessions(app: &mut HirdApp, section: &Section) {
    let key = sidebar_discovery::session_key(section);
    if app.ui.collapsed_groups.remove(&section.id) {
        app.ui.sidebar_discovery.revealed_sections.insert(key);
    } else {
        app.ui.sidebar_discovery.toggle_sessions(&key);
    }
    app.persist_prefs();
    app.ctx.request_repaint();
}

/// The hub badge (several saved hubs, P412) after the wordmark, and its menu: each saved hub
/// (name, address and connection, a check on the selected one) and **Hubs…**.
#[cfg(feature = "hub")]
fn hub_switcher(ui: &mut egui::Ui, app: &mut HirdApp, rect: Rect, actions: &mut Vec<Action>) -> bool {
    let Some(initial) = app.hub_badge() else { return false };
    let p = app.p;
    let rows = app.hub_rows();
    let current = rows.iter().find(|h| h.selected).map(|h| h.name.clone()).unwrap_or_default();
    let resp = ui.interact(rect, egui::Id::unique("hub-switcher"), Sense::click()).on_hover_text(format!("Hub: {current}. Switch hub"));
    let st = ux_side::or(ux_side::state(&resp, "sidebar.bar.hub"), Interaction { open: app.ui.hubs_menu, ..Interaction::default() });
    ux_side::icon_action(ui.painter(), &p, rect, st, ' ');
    // The selected hub's initial on a small primary plate.
    let plate = Rect::from_center_size(rect.center(), egui::Vec2::splat(row::ICON + space::XS));
    ui.painter().rect_filled(plate, hird_core::design::control::CHECK_RADIUS, p.primary);
    ui.painter().text(plate.center(), egui::Align2::CENTER_CENTER, &initial, ux::font(BOLD_CAPTION), p.on_primary);
    crate::anchors::record(ui.ctx(), "sidebar.bar.hub", Painted { visual: rect, hit: rect, text: Some(plate) });
    if resp.clicked() {
        app.ui.hubs_menu = !app.ui.hubs_menu;
    }
    let mut open = app.ui.hubs_menu;
    let mut entries: Vec<Entry> = rows
        .iter()
        .map(|h| Entry::Item(MenuRow { detail: Some(format!("{} · {}", h.detail, h.status)), ..MenuRow::new(h.name.clone()).checked(h.selected).id(format!("hub.{}", h.index)) }))
        .collect();
    entries.push(Entry::Gap);
    entries.push(Entry::Item(MenuRow::new("Hubs…").id("hub.settings")));
    entries.push(Entry::Scope("sidebar.hub".into()));
    ux_side::placed(ux_side::popup(egui::Popup::from_response(&resp)), resp.rect).kind(egui::PopupKind::Menu).open_bool(&mut open).close_behavior(egui::PopupCloseBehavior::CloseOnClick).show_surface("sidebar", |ui| {
        match ux_side::menu_body(ui, &p, egui::Id::unique("hub-switcher-menu"), &entries, 280.0, resp.id) {
            Some(i) if i < rows.len() => {
                if !rows[i].selected {
                    actions.push(Action::SelectHub(rows[i].index));
                }
            }
            Some(_) => actions.push(Action::SettingsPage(hird_core::settings::Page::Hubs)),
            None => {}
        }
    });
    app.ui.hubs_menu = open;
    true
}

const BOLD_CAPTION: hird_core::design::Type = hird_core::design::Type { bold: true, ..text::CAPTION };

#[derive(Clone, Copy, Debug)]
pub(crate) struct Drawer {
    opener: egui::Id,
}

fn forced_strip(app: &HirdApp, ctx: &egui::Context) -> bool {
    app.ui.layout_size.map_or_else(|| ctx.content_rect().width(), |size| size.x)
        < hird_core::design::shell::SIDEBAR_INLINE_FROM
}

pub(crate) fn toggle(app: &mut HirdApp, ctx: &egui::Context, opener: Option<egui::Id>) {
    if !forced_strip(app, ctx) {
        app.ui.sidebar.toggle();
    } else if app.ui.sidebar_drawer.is_some() {
        close_drawer(app, ctx);
    } else {
        open_drawer(app, ctx, opener, "expand");
    }
}

pub(crate) fn search(app: &mut HirdApp, ctx: &egui::Context, opener: Option<egui::Id>) {
    if forced_strip(app, ctx) {
        open_drawer(app, ctx, opener, "search");
    } else {
        app.ui.sidebar.collapsed = false;
    }
    app.ui.focus_search = true;
}

/// Shows the sidebar: the drawer over the forced strip on a narrow window, the inline
/// sidebar otherwise. Does nothing when it is already shown.
pub(crate) fn reveal(app: &mut HirdApp, ctx: &egui::Context, fallback: &'static str) {
    if forced_strip(app, ctx) {
        open_drawer(app, ctx, None, fallback);
    } else {
        app.ui.sidebar.collapsed = false;
    }
}

fn open_drawer(app: &mut HirdApp, ctx: &egui::Context, opener: Option<egui::Id>, fallback: &'static str) {
    if app.ui.sidebar_drawer.is_none() {
        let opener = opener.or_else(|| ctx.memory(|m| m.focused()))
            .unwrap_or_else(|| egui::Id::unique(("strip", fallback)));
        app.ui.sidebar_drawer = Some(Drawer { opener });
        app.ui.focus_search = true;
        ctx.request_repaint();
    }
}

fn close_drawer(app: &mut HirdApp, ctx: &egui::Context) {
    if let Some(drawer) = app.ui.sidebar_drawer.take() {
        app.ui.focus_search = false;
        ctx.memory_mut(|m| m.request_focus(drawer.opener));
        ctx.request_repaint();
    }
}

/// Transfer the sidebar before routing input, using the same TextEdit ID in either form.
pub(crate) fn fit_drawer(app: &mut HirdApp, ctx: &egui::Context, width: f32) {
    let is_wide = width >= hird_core::design::shell::SIDEBAR_INLINE_FROM;
    let editing = ctx.memory(|m| m.has_focus(search_field_id()));
    let was_inline = std::mem::replace(&mut app.ui.sidebar_was_inline, is_wide && !app.ui.sidebar.collapsed);
    if !is_wide {
        if was_inline && editing && app.ui.sidebar_drawer.is_none() {
            let opener = egui::Id::unique(("strip", "search"));
            app.ui.sidebar_drawer = Some(Drawer { opener });
        }
        return;
    }
    if app.ui.sidebar.collapsed && editing {
        // Keep the temporary field open when the user prefers a collapsed sidebar.
        return;
    }
    if app.ui.sidebar_drawer.take().is_some() && app.ui.sidebar.collapsed {
        ctx.memory_mut(|m| m.request_focus(egui::Id::unique(("strip", "expand"))));
    }
}

/// Escape belongs to the topmost popup before it belongs to the drawer.
pub(crate) fn drawer_keys(app: &mut HirdApp, ctx: &egui::Context) -> bool {
    if app.ui.sidebar_drawer.is_none() || app.ui.settings {
        return false;
    }
    if !crate::ux_dialog::any_open(ctx) && !egui::Popup::is_any_open(ctx) {
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            close_drawer(app, ctx);
        } else if crate::commander::consume_bound(ctx, app, Cmd::SearchThreads) {
            app.ui.focus_search = true;
        } else if crate::commander::consume_bound(ctx, app, Cmd::ToggleSidebar) {
            close_drawer(app, ctx);
        }
    }
    true
}

pub(crate) fn show_drawer(ui: &mut egui::Ui, app: &mut HirdApp, body: Rect, map: &AttentionMap, now: i64, actions: &mut Vec<Action>) {
    use crate::anchors::{self, OverlayPolicy};
    if app.ui.sidebar_drawer.is_none() || !body.is_positive() {
        return;
    }
    let ctx = ui.ctx().clone();
    let rect = body.with_max_x(body.left() + body.width().min(hird_core::design::shell::SIDEBAR_DRAWER_WIDTH));
    anchors::forget(&ctx, "sidebar.");
    anchors::region(&ctx, "sidebar-drawer", rect);
    let before = actions.len();
    let shown = egui::Area::new(egui::Id::unique("sidebar-drawer"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .constrain_to(body)
        .show(&ctx, |ui| {
            ui.set_clip_rect(body);
            // The dismiss target consumes clicks outside the drawer, leaving the caption free.
            let backdrop = body.with_min_x(rect.right());
            if backdrop.is_positive() {
                let outside = ui.interact(backdrop, ui.scope_id().with("outside"), Sense::CLICK);
                ui.painter().rect_filled(backdrop, 0.0, app.p.scrim);
                anchors::surface(&ctx, ui.layer_id(), "sidebar.drawer.backdrop", "sidebar-drawer", backdrop, OverlayPolicy::Transient);
                if outside.clicked() && !egui::Popup::is_any_open(&ctx) {
                    close_drawer(app, &ctx);
                }
            }
            ui.set_min_size(body.size());
            ui.set_clip_rect(rect);
            ui.painter().rect_filled(rect, 0.0, app.p.panel);
            anchors::surface(&ctx, ui.layer_id(), "sidebar.drawer", "sidebar-drawer", rect, OverlayPolicy::Transient);
            anchors::record(&ctx, "sidebar.drawer", ux_side::passive(Painted { visual: rect, hit: rect, text: None }));
            show_contents(ui, app, map, now, rect, actions);
        });

    if actions[before..].iter().any(|action| matches!(action,
        Action::Desktop(_) | Action::Open(_) | Action::OpenRequest(_) | Action::NewThread | Action::NewProject(_) | Action::NewAt { .. }
        | Action::Nav(_) | Action::NeedsNext | Action::Settings(true) | Action::SettingsPage(_)))
    {
        close_drawer(app, &ctx);
    }
    if app.ui.sidebar_drawer.is_some()
        && !egui::Popup::is_any_open(&ctx)
        && !crate::ux_dialog::any_open(&ctx)
        && !ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id))
            .is_some_and(|r| r.layer_id == shown.response.layer_id)
    {
        ctx.memory_mut(|m| m.request_focus(search_field_id()));
    }
}

/// The sidebar in `side` (the whole column, the title-bar row included): the bar, the search
/// field, the list, the selection bar and the footer, every item a row whose content starts at
/// x = 20 (docs: spec-shell §2).
pub(crate) fn show(ui: &mut egui::Ui, app: &mut HirdApp, map: &AttentionMap, now: i64, side: Rect, actions: &mut Vec<Action>) {
    crate::anchors::record(ui.ctx(), "shell.sidebar", ux_side::passive(Painted { visual: side, hit: side, text: None }));
    show_contents(ui, app, map, now, side, actions);
}

fn show_contents(ui: &mut egui::Ui, app: &mut HirdApp, map: &AttentionMap, now: i64, side: Rect, actions: &mut Vec<Action>) {
    // A fresh install: just the name, a disabled search field, and the footer (screen 07).
    let fresh = hird_core::first_run::is_first_run(&app.client.state) && app.ui.sidebar_tab != hird_core::schedules::SidebarTab::Desktops && !app.client.state.targets.iter().any(|t| t.entry.state.daemon.as_ref().is_some_and(|d| d.remote_desktop));
    let bar = Rect::from_min_size(side.min, vec2(side.width(), crate::titlebar::HEIGHT));
    top_bar(ui, app, map, now, bar, fresh, actions);
    // **Threads | Schedules | Desktops** (P627): a row of its own under the bar, so the bar's history
    // buttons, Needs you and New keep their room at every width.
    let mut below_bar = bar.bottom();
    if !fresh {
        let tabs = Rect::from_min_size(pos2(side.left() + INSET + row::PAD_X, below_bar), vec2(side.width() - (INSET + row::PAD_X) * 2.0, control::HEIGHT));
        crate::schedules_ui::switch(ui, app, tabs, actions);
        below_bar = tabs.bottom();
    }
    let search = Rect::from_min_size(pos2(side.left() + INSET, below_bar), vec2(side.width() - INSET * 2.0, control::HEIGHT));
    search_field(ui, app, search, !fresh);
    sidebar_view::upkeep_search(app);
    if let Some(at) = sidebar_view::search_deadline(app) {
        ui.ctx().request_repaint_after(at.saturating_duration_since(std::time::Instant::now()));
    }
    let foot = Rect::from_min_max(pos2(side.left() + INSET, side.bottom() - INSET - row::ONE), pos2(side.right() - INSET, side.bottom() - INSET));
    let mut bottom = foot.top() - space::S;
    let sel_bar = bar_height(ui, app, side.width() - INSET * 2.0).map(|h| {
        let r = Rect::from_min_max(pos2(side.left() + INSET, bottom - h), pos2(side.right() - INSET, bottom));
        bottom = r.top() - space::S;
        r
    });
    let mut top = search.bottom() + space::S;
    // Searching (P631): title matches from the hub, then In conversations; the find request is
    // made by the shared upkeep (view_controller::sidebar_view::upkeep_search).
    let mut found = false;
    if app.ui.sidebar_tab == hird_core::schedules::SidebarTab::Desktops {
        crate::desktop_ui::list(ui, app, Rect::from_min_max(pos2(side.left(), top), pos2(side.right(), bottom)), actions);
        footer(ui, app, now, foot, actions);
        return;
    }
    // The Schedules tab (P627): its own list, filtered by the same search field.
    if app.ui.sidebar_tab == hird_core::schedules::SidebarTab::Schedules {
        crate::schedules_ui::list(ui, app, now, Rect::from_min_max(pos2(side.left(), top), pos2(side.right(), bottom)), actions);
        footer(ui, app, now, foot, actions);
        return;
    }
    if app.client.state.find.is_some() {
        find_results(ui, app, map, Rect::from_min_max(pos2(side.left(), top), pos2(side.right(), bottom)), actions);
        found = true;
    }
    if !found {
        top = inbox_rows(ui, app, side, top, actions);
        list(ui, app, map, now, Rect::from_min_max(pos2(side.left(), top), pos2(side.right(), bottom)), actions);
        if let Some(r) = sel_bar {
            selection_bar(ui, app, r, actions);
        }
    }
    footer(ui, app, now, foot, actions);
}

/// The bar (40, in the title-bar row): wordmark at 20 · back, forward, needs-you · flexible ·
/// Mark all as read (open envelope, while anything is unread) · New · collapse (its hit area
/// ending at width − 8). Measured: when back, forward and needs-you do not fit, they move
/// together into one `⋯` that lists them with their keys; when the envelope does not fit
/// beside that `⋯`, Mark all as read moves into it too.
#[allow(clippy::too_many_arguments, reason = "the bar needs the window's state")]
fn top_bar(ui: &mut egui::Ui, app: &mut HirdApp, map: &AttentionMap, now: i64, bar: Rect, fresh: bool, actions: &mut Vec<Action>) {
    let p = app.p;
    let cy = bar.center().y;
    let wm = ux_side::wordmark(ui, &p, bar.left() + INSET + row::PAD_X, cy);
    crate::anchors::record(ui.ctx(), "sidebar.bar.wordmark", ux_side::passive(Painted { visual: wm, hit: wm, text: Some(wm) }));
    if fresh {
        return;
    }
    let mut x = wm.right() + space::S;
    #[cfg(feature = "hub")]
    if hub_switcher(ui, app, ux_side::icon_hit(x, cy), actions) {
        x += row::ICON_HIT;
    }
    let collapse = Rect::from_min_size(pos2(bar.right() - INSET - row::ICON_HIT, cy - row::ICON_HIT / 2.0), egui::Vec2::splat(row::ICON_HIT));
    let resp = ui.interact(collapse, egui::Id::unique("sidebar-collapse"), Sense::click());
    let painted = ux_side::icon_action(ui.painter(), &p, collapse, ux_side::state(&resp, "sidebar.bar.collapse"), icon::SIDEBAR);
    crate::anchors::record(ui.ctx(), "sidebar.bar.collapse", painted);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Collapse the sidebar"));
    if resp.on_hover_text(crate::commander::tip(app, "Collapse the sidebar", Cmd::ToggleSidebar)).clicked() {
        if app.ui.sidebar_drawer.is_some() {
            close_drawer(app, ui.ctx());
        } else {
            app.ui.sidebar.toggle();
        }
    }
    let size = ux_side::quiet_size(ui, "New");
    let new = Rect::from_min_size(pos2(collapse.left() - size.x, cy - size.y / 2.0), size);
    new_menu(ui, app, new, actions);
    // The envelope shows while Updates has a card (an unread thread, or one waiting for the user).
    let updates = if app.startup_stale() { 0 } else { hird_core::sidebar::updates_count(&app.client.state, map) };
    // The envelope sits left of New only while it leaves room for the `⋯` (or back) at `x`;
    // in a narrower bar it moves into the `⋯` menu instead of overlapping it.
    let mark_rect = Rect::from_min_size(pos2(new.left() - row::ICON_HIT, cy - row::ICON_HIT / 2.0), egui::Vec2::splat(row::ICON_HIT));
    let mark_inline = updates > 0 && x + row::ICON_HIT + space::S <= mark_rect.left();
    let right_edge = if mark_inline {
        mark_all_read_button(ui, app, mark_rect, updates, "sidebar.bar.markRead", actions);
        mark_rect.left()
    } else {
        new.left()
    };
    let needs = app.needs_count(map, now);
    let needs_w = if needs > 0 { ux_side::needs_width(ui, needs) } else { 0.0 };
    if x + row::ICON_HIT * 2.0 + needs_w + space::S <= right_edge {
        crate::nav::button(ui, app, ux_side::icon_hit(x, cy), false, actions);
        crate::nav::button(ui, app, ux_side::icon_hit(x + row::ICON_HIT, cy), true, actions);
        if needs > 0 {
            let r = Rect::from_min_size(pos2(x + row::ICON_HIT * 2.0, cy - row::ICON_HIT / 2.0), vec2(needs_w, row::ICON_HIT));
            needs_button(ui, app, r, needs, "sidebar.bar.needs", actions);
        }
    } else {
        let folded = if mark_inline { 0 } else { updates };
        overflow(ui, app, ux_side::icon_hit(x, cy), needs, folded, actions);
    }
}

/// The envelope beside New in the top bar and strip: it opens Updates (updates-gist), whose
/// **Mark all as read** clears every mark. Drawn only while Updates has a card; `count` is
/// only for the tooltip.
pub(crate) fn mark_all_read_button(ui: &mut egui::Ui, app: &HirdApp, rect: Rect, count: usize, anchor: &str, actions: &mut Vec<Action>) {
    let p = app.p;
    let tip = hird_core::sidebar::updates_tooltip(count);
    let resp = ui.interact(rect, egui::Id::unique(anchor), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &tip));
    let painted = ux_side::icon_action(ui.painter(), &p, rect, ux_side::state(&resp, anchor), icon::MAIL_READ);
    crate::anchors::record(ui.ctx(), anchor, painted);
    if resp.on_hover_text(tip).clicked() {
        actions.push(Action::OpenUpdates);
    }
}

/// The bar's **New** (P607): a menu with **Thread** (its key) and **Project ▸**, whose
/// submenu lists the targets; an offline target is disabled with why.
fn new_menu(ui: &mut egui::Ui, app: &mut HirdApp, rect: Rect, actions: &mut Vec<Action>) {
    let p = app.p;
    let resp = ui.interact(rect, egui::Id::unique("sidebar-new"), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "New"));
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let st = ux_side::or(ux_side::state(&resp, "sidebar.bar.new"), Interaction { open, ..Interaction::default() });
    let painted = ux_side::quiet(ui, &p, rect, st, "New");
    crate::anchors::record(ui.ctx(), "sidebar.bar.new", painted);
    if app.ui.sidebar_tab == hird_core::schedules::SidebarTab::Desktops {
        if resp.on_hover_text("New desktop").clicked() { actions.push(Action::Desktop(None)); }
        return;
    }
    if app.ui.sidebar_tab == hird_core::schedules::SidebarTab::Schedules {
        // In the Schedules tab New starts a schedule draft (P627).
        if resp.on_hover_text("New schedule").clicked() {
            actions.push(Action::NewSchedule);
        }
        return;
    }
    let resp = resp.on_hover_text(hird_core::sidebar::NEW_TIP);
    new_menu_popup(app, &resp, actions);
}

/// The New menu (P607) under `resp`: the sidebar bar's **New** and the collapsed strip's `+`.
pub(crate) fn new_menu_popup(app: &HirdApp, resp: &egui::Response, actions: &mut Vec<Action>) {
    let p = app.p;
    let entries = new_menu_entries(app);
    ux_side::placed(ux_side::popup(egui::Popup::menu(resp)), resp.rect).show_surface("sidebar", |ui| {
        let path = ux_side::menu_body_path(ui, &p, egui::Id::unique("sidebar-new-menu"), &entries, 160.0, resp.id);
        match path.as_deref().and_then(|path| ux_side::chosen_path_id(&entries, path)) {
            Some(hird_core::sidebar::NEW_THREAD_ID) => actions.push(Action::NewThread),
            Some(crate::dashboard::NEW_DASHBOARD_ID) => actions.push(Action::NewDashboard),
            Some(id) => {
                if let Some(target) = hird_core::sidebar::new_project_choice(&app.client.state, id) {
                    actions.push(Action::NewProject(target));
                }
            }
            None => {}
        }
    });
}

/// The New menu's rows (P607): **Thread**, **Dashboard** (docs/19), then **Project**, a
/// submenu of the targets.
pub(crate) fn new_menu_entries(app: &HirdApp) -> Vec<Entry> {
    use hird_core::sidebar as side;
    let targets = side::new_project_targets(&app.client.state);
    let mut submenu = vec![Entry::Scope("sidebar.new.project".into())];
    submenu.extend(targets.iter().map(|t| {
        Entry::Item(MenuRow { disabled: t.reason.is_some(), reason: t.reason.clone(), ..MenuRow::new(t.label.clone()).id(t.id()) })
    }));
    let project = MenuRow {
        disabled: targets.is_empty(),
        reason: targets.is_empty().then(|| side::NO_TARGETS.to_owned()),
        submenu,
        ..MenuRow::new(side::NEW_PROJECT_LABEL).id(side::NEW_PROJECT_ID)
    };
    let why = crate::dashboard::new_unavailable(&app.client.state);
    let dashboard = MenuRow { disabled: why.is_some(), reason: why.map(str::to_owned),
        ..MenuRow::new(crate::dashboard::NEW_DASHBOARD_LABEL).id(crate::dashboard::NEW_DASHBOARD_ID) };
    vec![
        Entry::Scope("sidebar.new".into()),
        Entry::Item(MenuRow::new(side::NEW_THREAD_LABEL).trailing(app.ui.bindings.label(Cmd::NewThread)).id(side::NEW_THREAD_ID)),
        Entry::Item(dashboard),
        Entry::Item(project),
    ]
}

/// The Needs-you count (D117): the `!` mark and the number, shown only while some thread needs
/// the user. Each press opens the next one.
pub(crate) fn needs_button(ui: &mut egui::Ui, app: &HirdApp, rect: Rect, n: usize, anchor: &'static str, actions: &mut Vec<Action>) {
    let resp = crate::ux::interact(ui, rect, egui::Id::unique(anchor), Sense::click());
    let label = NeedsCycle::tooltip(n);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    let painted = ux_side::needs_count(ui, &app.p, rect, ux_side::state(&resp, anchor), n);
    crate::anchors::record(ui.ctx(), anchor, painted);
    if resp.on_hover_text(crate::commander::tip(app, &label, Cmd::NeedsNext)).clicked() {
        actions.push(Action::NeedsNext);
    }
}

/// The bar's `⋯` when back, forward and needs-you do not fit: one menu listing them with
/// their keys.
fn overflow(ui: &mut egui::Ui, app: &mut HirdApp, rect: Rect, needs: usize, updates: usize, actions: &mut Vec<Action>) {
    let p = app.p;
    let resp = ui.interact(rect, egui::Id::unique("sidebar-overflow"), Sense::click()).on_hover_text("Back, forward and threads that need you");
    let popup_id = egui::Popup::default_response_id(&resp);
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let st = ux_side::or(ux_side::state(&resp, "sidebar.bar.overflow"), Interaction { open, ..Interaction::default() });
    let painted = ux_side::icon_action(ui.painter(), &p, rect, st, icon::MORE);
    crate::anchors::record(ui.ctx(), "sidebar.bar.overflow", painted);
    let exists = |pl: &hird_core::history::Place| app.place_exists(pl);
    let (back, fwd) = (app.ui.history.can_back(&exists), app.ui.history.can_forward(&exists));
    let mut entries: Vec<_> = hird_core::sidebar::navigation_entries(back, fwd, needs).into_iter()
        .map(|entry| Entry::Item(MenuRow { disabled: !entry.enabled, ..MenuRow::new(entry.label)
            .trailing(app.ui.bindings.label(entry.command)).id(entry.id) }))
        .collect();
    // In a bar too narrow for the envelope, Updates is listed here.
    if updates > 0 {
        entries.push(Entry::Item(MenuRow::new(hird_core::sidebar::UPDATES).id("nav.updates")));
    }
    entries.push(Entry::Scope("sidebar.overflow".into()));
    ux_side::placed(ux_side::popup(egui::Popup::menu(&resp)), resp.rect).show_surface("sidebar", |ui| match ux_side::menu_body(ui, &p, egui::Id::unique("sidebar-overflow-menu"), &entries, 220.0, resp.id) {
        Some(0) => actions.push(Action::Nav(-1)),
        Some(1) => actions.push(Action::Nav(1)),
        Some(2) => actions.push(Action::NeedsNext),
        Some(3) if updates > 0 => actions.push(Action::OpenUpdates),
        _ => {}
    });
}

/// The list's rows and headers, virtualised, with sticky headers and the painted scrollbar.
fn list(ui: &mut egui::Ui, app: &mut HirdApp, map: &AttentionMap, now: i64, area: Rect, actions: &mut Vec<Action>) {
    let (fresh, layout_version) = crate::sidebar_cache::window_sections_versioned(app, map, now);
    // Rows do not jump under the pointer (D116): while it is over the list, or a row's menu
    // is open, a reorder waits until it leaves.
    let pointer = ui.ctx().pointer_hover_pos();
    // A drag of rows to another group (D144) holds it too, wherever the pointer is.
    let hold = app.ui.drag.is_some()
        || (app.shots.is_none()
            && (matches!(app.ui.menu, Some(Menu::Context(_) | Menu::Selection(_) | Menu::Header(_))) || pointer.is_some_and(|pt| app.ui.list_rect.is_some_and(|r| r.contains(pt)))));
    let fresh_ptr = std::rc::Rc::as_ptr(&fresh) as usize;
    let secs = app.ui.steady.apply_shared_version(fresh, layout_version, hold);
    let secs_ptr = std::rc::Rc::as_ptr(&secs) as usize;
    let cache_version = if secs_ptr == fresh_ptr { layout_version } else { 0 };
    // The multi-selection (D138) keeps only rows still listed, in the order they are shown.
    if !crate::sidebar_cache::list_order_matches(app, secs_ptr, cache_version) {
        let (order, sections) = list_rows(app, &secs);
        set_list_order(app, order, sections);
        crate::sidebar_cache::remember_list_order(app, secs_ptr, cache_version);
    } else if !app.ui.list_sel.is_empty() {
        let order = std::mem::take(&mut app.ui.list_order);
        app.ui.list_sel.retain_listed(&order);
        app.ui.list_order = order;
    }
    let order = std::mem::take(&mut app.ui.list_order);
    list_keys(ui.ctx(), app, &order);
    app.ui.list_order = order;
    app.ui.list_rows.clear();
    app.ui.list_heads.clear();
    app.ui.drop_zones.clear();
    app.ui.header_menu_drawn = false;
    let tint = ui.painter_at(area);
    let drop_fill = tint.add(egui::Shape::Noop);
    let older_reveal = app.ui.sidebar_older_reveal.take();
    // Pinned always visible (P610): the Pinned section is a band of its own above the list,
    // which scrolls beneath it. The band is at most `PINNED_SHARE` of the list's height (never
    // less than its header and one row); past that, it scrolls inside itself.
    let split = app.ui.ordering.pinned_visible && secs.first().is_some_and(|s| s.kind == SectionKind::Pinned);
    let (pinned, rest) = secs.split_at(usize::from(split));
    let mut list_rect = None;
    let rest_area = if split {
        let pinned_layout = crate::sidebar_cache::pane_layout(app, pinned, secs_ptr, cache_version, true, build_pane_layout);
        let natural = pinned_layout.total;
        let cap = (area.height() * PINNED_SHARE).max(HEAD + ROW2);
        let band = Rect::from_min_size(area.min, vec2(area.width(), natural.min(cap).min(area.height())));
        list_rect = Some(pane(ui, app, now, pinned, pinned_layout, band, true, None, actions));
        Rect::from_min_max(pos2(area.left(), (band.bottom() + HEAD_GAP).min(area.bottom())), area.max)
    } else {
        area
    };
    let rest_layout = crate::sidebar_cache::pane_layout(app, rest, secs_ptr, cache_version, false, build_pane_layout);
    let shown = pane(ui, app, now, rest, rest_layout, rest_area, false, older_reveal, actions);
    app.ui.list_rect = Some(list_rect.map_or(shown, |band: Rect| band.union(shown)));
    drag_overlay(ui, app, &secs, &tint, drop_fill, actions);
}

/// A section's lines (headers, rows, captions), each at its top with its height, precomputed
/// section header positions, and their total height.
fn build_pane_layout(app: &HirdApp, secs: &[Section]) -> CachedPaneLayout {
    let mut lines: Vec<(f32, f32, LineSlot)> = Vec::new();
    let mut heads: Vec<(f32, usize)> = Vec::new();
    let mut y = 0.0;
    let mut first = true;
    let mut older_scopes = std::collections::BTreeSet::new();
    for (si, s) in secs.iter().enumerate() {
        if s.header.is_some() {
            if !first {
                y += HEAD_GAP;
            }
            lines.push((y, HEAD, LineSlot::Head(si)));
            heads.push((y, si));
            y += HEAD;
        }
        first = false;
        for (r, row) in s.visible_rows().iter().enumerate() {
            if s.discovery.as_ref().is_some_and(|discovery| discovery.caption_at == Some(r)) {
                let height = hird_core::design::menu::HEADER;
                lines.push((y, height, LineSlot::Discovered(si)));
                y += height;
            }
            let h = if row.line2.is_some() { ROW2 } else { ROW };
            lines.push((y, h, LineSlot::Row(si, r)));
            y += h;
        }
        if !s.collapsed && !s.settled_rows.is_empty() {
            if y > 0.0 { y += HEAD_GAP; }
            lines.push((y, HEAD, LineSlot::Settled(si)));
            y += HEAD;
            if settled_visible(app, s, &app.ui.search) {
                for (r, row) in s.settled_rows.iter().enumerate() {
                    let h = if row.line2.is_some() { ROW2 } else { ROW };
                    lines.push((y, h, LineSlot::SettledRow(si, r)));
                    y += h;
                }
            }
        }
        if app.ui.grouping.show_older
            && let Some((scope, older)) = sidebar_discovery::older_lines(&app.client.state, s, &app.ui.search)
            && older_scopes.insert(scope.clone())
        {
            for line in older {
                let height = if matches!(line, OlderLine::Status(..)) { hird_core::design::menu::HEADER } else { ROW };
                lines.push((y, height, LineSlot::Older(si, scope.clone(), line)));
                y += height;
            }
        }
    }
    CachedPaneLayout { lines, heads, total: y }
}

/// One scrolling part of the list, virtualised, with sticky headers and the painted scrollbar:
/// the whole list, or (P610) the Pinned band (`band`) or the rest below it. Its visible rect.
#[allow(clippy::too_many_arguments, reason = "a part of the list is drawn from all of these")]
fn pane(ui: &mut egui::Ui, app: &mut HirdApp, now: i64, secs: &[Section], layout: std::rc::Rc<CachedPaneLayout>, area: Rect, band: bool, older_reveal: Option<OlderScope>, actions: &mut Vec<Action>) -> Rect {
    let p = app.p;
    let lines = &layout.lines;
    let total = layout.total;
    let (salt, anchor, scope) = if band {
        ("sidebar-pinned", "sidebar.pinned.scroll", "sidebar-pinned-scope")
    } else {
        ("sidebar-list", "sidebar.scroll", "sidebar-list-scope")
    };
    let zones_from = app.ui.drop_zones.len();
    let list_h = area.height();
    let selected = app.client.state.selected_thread().cloned();
    let mut sa = egui::ScrollArea::vertical()
        .id_salt(salt)
        .max_height(list_h)
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
    if let Some(v) = ux_side::take_scroll(ui.ctx(), anchor) {
        sa = sa.vertical_scroll_offset(v);
    }
    if !band && app.ui.sidebar_to_end {
        // Held for the screenshot's settle frames (the area learns its size on the first).
        app.ui.sidebar_to_end = app.shots.is_some();
        sa = sa.vertical_scroll_offset((total - list_h).max(0.0));
    }
    let saved = app.startup_stale();
    let shown = HirdApp::saved_scroll_ui(ui, saved, area, scope, |ui| {
        ui.set_clip_rect(area);
        sa.show_viewport(ui, |ui, view| {
            if saved { ui.disable(); ui.set_opacity(1.0); }
            ui.set_height(total);
            let origin = ui.max_rect().top();
            let left = ui.max_rect().left() + INSET;
            let width = ui.max_rect().width() - INSET * 2.0;
            if let Some(scope) = older_reveal
                && let Some((top, height, _)) = lines.iter().find(|(_, _, line)| {
                    matches!(line, LineSlot::Older(_, current, _) if *current == scope)
                })
                && (*top < view.top() || top + height > view.bottom())
            {
                ui.scroll_to_rect(Rect::from_min_size(pos2(left, origin + top), vec2(width, *height)), Some(egui::Align::Center));
            }
            // The sticky stack (cross-machine-projects): the active project heading, under it
            // its machine, under that its worktree. The next section of a level pushes that
            // level (and those under it) away; the next top-level section pushes the whole stack.
            let heads = &layout.heads;
            let at = view.top();
            let depth = |si: usize| head_depth(app, &secs[si]);
            let mut chain: Vec<(usize, usize)> = Vec::new();
            let (mut lo, mut hi) = (0, heads.len());
            for d in 0..3 {
                #[allow(clippy::cast_precision_loss, reason = "at most three levels")]
                let reach = at + HEAD * d as f32;
                let Some(i) = heads[lo..hi].iter().rposition(|(y, si)| depth(*si) == d && *y <= reach).map(|i| lo + i) else { break };
                let end = heads[i + 1..hi].iter().position(|(_, si)| depth(*si) <= d).map_or(hi, |j| i + 1 + j);
                chain.push((i, end));
                lo = i + 1;
                hi = end;
            }
            let rect_at = |y| Rect::from_min_size(pos2(left, origin + y), vec2(width, HEAD));
            let boundary = |end: usize| heads.get(end).map_or(f32::INFINITY, |(y, _)| *y - HEAD_GAP);
            let mut sticky: Vec<Option<(&Section, Rect)>> = Vec::with_capacity(chain.len());
            let mut prev: Option<f32> = None;
            for (d, (i, end)) in chain.iter().enumerate() {
                // This heading and those under it leave together at its boundary.
                #[allow(clippy::cast_precision_loss, reason = "at most three levels")]
                let under = (chain.len() - d) as f32 * HEAD;
                let top = prev.map_or(at, |t| t + HEAD).min(boundary(*end) - under);
                prev = Some(top);
                sticky.push(Some((&secs[heads[*i].1], rect_at(top))));
            }
            let clip = ui.clip_rect();
            let covered = sticky.iter().flatten().map(|(_, rect)| rect.bottom()).fold(clip.top(), f32::max);
            ui.set_clip_rect(clip.with_min_y(covered));
            // Rows, only those in view: O(log N) binary search over monotonically ordered lines.
            let clip_top = ui.clip_rect().top();
            let first_visible = lines.partition_point(|(ly, h, _)| origin + ly + h <= clip_top);
            for (ly, h, line) in &lines[first_visible..] {
                if *ly > view.bottom() {
                    break;
                }
                // The sticky painter owns the header once its natural top is above the clip.
                // One widget keeps the same keyboard focus while its visible position changes.
                if matches!(line, LineSlot::Head(si) if sticky.iter().flatten().any(|(pinned, _)| pinned.id == secs[*si].id)) {
                    continue;
                }
                let rect = Rect::from_min_size(pos2(left, origin + ly), vec2(width, *h));
                let si = match line {
                    LineSlot::Head(si) | LineSlot::Discovered(si) | LineSlot::Row(si, _) | LineSlot::Settled(si) | LineSlot::SettledRow(si, _) | LineSlot::Older(si, ..) => *si,
                };
                let s = &secs[si];
                let id = &s.id;
                // Where each section is, for dropping dragged rows on it (D144).
                let drop_rect = rect.intersect(ui.clip_rect());
                match app.ui.drop_zones.last_mut() {
                    Some((last, zone)) if last == id => *zone = zone.union(drop_rect),
                    _ => app.ui.drop_zones.push((id.clone(), drop_rect)),
                }
                match line {
                    LineSlot::Head(_) => {
                        app.ui.list_heads.push((s.id.clone(), rect));
                        header(ui, app, s, rect, actions);
                    }
                    LineSlot::Discovered(_) => {
                        let text_rect = ui.painter().text(
                            pos2(ux::anatomy(rect, true, 0).text_x, rect.center().y),
                            egui::Align2::LEFT_CENTER, sidebar_discovery::DISCOVERED_CAPTION, ux::font(text::CAPTION), p.text2,
                        );
                        ux_side::record_visible(ui, format!("sidebar.group.{}.discovered.header", s.id),
                            ux_side::passive(Painted { visual: rect, hit: rect, text: Some(text_rect) }));
                    }
                    LineSlot::Row(_, r) => row(ui, app, s, *r, rect, selected.as_ref(), now, actions),
                    LineSlot::Settled(_) => settled_header(ui, app, s, rect, actions),
                    LineSlot::SettledRow(_, r) => thread_row(ui, app, s, &s.settled_rows[*r], rect, selected.as_ref(), now, actions, 0),
                    LineSlot::Older(_, scope, line) => older_line(ui, app, s, scope, line, rect, actions),
                }
            }
            for (i, (s, rect)) in sticky.iter().enumerate().filter_map(|(i, s)| s.map(|s| (i, s))) {
                let anchor_clip = if i > 0 {
                    clip.with_min_y(sticky[i - 1].map_or(clip.top(), |(_, r)| r.bottom().max(clip.top())))
                } else { clip };
                let visible = rect.intersect(anchor_clip);
                if !visible.is_positive() { continue; }
                ui.set_clip_rect(anchor_clip);
                ui.painter().rect_filled(Rect::from_min_max(pos2(left - INSET, rect.top()), pos2(left + width + INSET, rect.bottom())), 0.0, p.panel);
                app.ui.list_heads.push((s.id.clone(), rect));
                if let Some((_, zone)) = app.ui.drop_zones[zones_from..].iter_mut().find(|(id, _)| *id == s.id) {
                    *zone = zone.union(visible);
                } else {
                    app.ui.drop_zones.insert(zones_from, (s.id.clone(), visible));
                }
                header(ui, app, s, rect, actions);
            }
            ui.set_clip_rect(clip);
        })
    });
    ux_side::scrollbar(ui, &p, area, &shown, anchor);
    // Keep this part's zones inside its visible area.
    for (_, z) in &mut app.ui.drop_zones[zones_from..] {
        *z = z.intersect(shown.inner_rect);
    }
    shown.inner_rect
}

/// A sidebar report stays reachable when the sidebar folds to its strip.
pub(crate) fn floating_notice(ui: &egui::Ui, app: &mut HirdApp, at: egui::Pos2, actions: &mut Vec<Action>) -> Option<egui::Rect> {
    use hird_core::moving::{UNDO, UNDO_HINT};
    let report = app.client.bulk_report.as_ref().map(|report| (report.text.clone(), report.detail.join("\n")));
    let moved = report.is_none();
    let (message, reason) = report.or_else(|| app.client.move_notice.as_ref().map(|notice| (notice.text.clone(), String::new())))?;
    let p = app.p.on_raised();
    let undo_width = if moved { ux_side::quiet_size(ui, UNDO).x + space::S } else { 0.0 };
    let slots = row::ICON_HIT + space::S + undo_width;
    let width = (ux_side::width(ui, &message, ux::font(text::CAPTION)) + slots + space::M * 2.0)
        .min(hird_core::design::moving::PREVIEW_MAX_WIDTH);
    let slots = slots + if moved { 0.0 } else { row::SLOT + space::S };
    let g = crate::ux_dialog::wrapped(ui, &message, text::CAPTION, p.text2, (width - slots - space::M * 2.0).max(1.0));
    let height = g.size().y.max(row::ONE) + space::M * 2.0;
    let top = pos2(at.x, (at.y - height).max(ui.ctx().content_rect().top() + space::S));
    let shown = egui::Area::new(egui::Id::unique("sidebar-foot-notice")).order(egui::Order::Foreground).fixed_pos(top).show(ui.ctx(), |ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        ui.painter().add(ux::shadow(&p, hird_core::design::depth::MENU).as_shape(rect, egui::CornerRadius::from(radius::CARD)));
        ui.painter().rect_filled(rect, radius::CARD, p.raised);
        let inner = rect.shrink(space::M);
        let cy = inner.center().y;
        let r = Rect::from_center_size(pos2(inner.right() - row::ICON_HIT / 2.0, cy), egui::Vec2::splat(row::ICON_HIT));
        let close_id = egui::Id::unique("selection-bar-close");
        let undo_id = egui::Id::unique("move-notice-undo");
        let mut focus = false;
        if moved {
            let undo_r = Rect::from_center_size(pos2(r.left() - space::S - (undo_width - space::S) / 2.0, cy), vec2(undo_width - space::S, row::ONE));
            let undo = ui.interact(undo_r, undo_id, Sense::click()).on_hover_text(UNDO_HINT);
            undo.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, UNDO));
            let painted = ux_side::quiet(ui, &p, undo_r, ux_side::state(&undo, "sidebar.move.undo"), UNDO);
            ux_side::record_visible(ui, "sidebar.move.undo", painted);
            focus |= undo.has_focus();
            if undo.clicked() {
                actions.push(Action::UndoMove);
            }
        }
        let close = ui.interact(r, close_id, Sense::click()).on_hover_text("Dismiss");
        close.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Dismiss"));
        let close_anchor = if moved { "sidebar.move.dismiss" } else { "sidebar.report.dismiss" };
        ux_side::record_visible(ui, close_anchor, ux_side::icon_action(ui.painter(), &p, r, ux_side::state(&close, close_anchor), icon::CLOSE));
        focus |= close.has_focus();
        if focus {
            let id = if close.has_focus() { close_id } else { undo_id };
            ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter { escape: true, ..Default::default() }));
        }
        let owns_keyboard = focus || ui.memory(|m| {
            m.focused().is_none() && (m.had_focus_last_frame(close_id) || moved && m.had_focus_last_frame(undo_id))
        });
        let escape = owns_keyboard && !crate::ux_dialog::any_open(ui.ctx())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if close.clicked() || escape {
            if moved {
                actions.push(Action::DismissMoveNotice);
            } else {
                app.client.bulk_report = None;
            }
        }
        let pos = pos2(inner.left() + if moved { 0.0 } else { row::SLOT + space::S }, cy - g.size().y / 2.0);
        let message_rect = Rect::from_min_size(pos, g.size());
        if !moved {
            ux::glyph(ui.painter(), pos2(inner.left() + row::SLOT / 2.0, cy), row::ICON, icon::WARNING, p.needs);
            ui.interact(message_rect, ui.scope_id().with("details"), Sense::hover()).on_hover_text(reason);
        }
        ui.painter().galley(pos, g, p.text2);
        crate::anchors::region(ui.ctx(), "sidebar-notice", rect);
        ux_side::record_visible(ui, "sidebar.notice", crate::anchors::Anchor { visual: rect, hit: None, text: Some(message_rect) });
        rect
    });
    crate::anchors::surface(ui.ctx(), shown.response.layer_id, "sidebar.notice", "sidebar", shown.inner, crate::anchors::OverlayPolicy::Clear);
    Some(shown.inner)
}

/// The bar under the list, if it shows: one line for a selection, up to three for a report.
fn bar_height(ui: &egui::Ui, app: &HirdApp, width: f32) -> Option<f32> {
    if !app.ui.list_sel.is_empty() {
        return Some(BAR_H);
    }
    let Some(r) = app.client.bulk_report.as_ref() else {
        // After a move that needed no confirmation: "Moved 2 threads to api · Undo" (D144).
        return app.client.move_notice.as_ref().map(|_| BAR_H);
    };
    let g = report_galley(ui, app, &r.text, width);
    Some(BAR_H.max(g.size().y + row::PAD_Y * 2.0))
}

/// The bar under the list (D138), on the faint surface, its text at the content edge: "3
/// selected · Archive · Mute ×" while rows are selected; "Moved 2 threads to api · Undo ×"
/// after a move (D144); otherwise the report of the last bulk Archive that did not simply
/// succeed, until closed.
fn selection_bar(ui: &mut egui::Ui, app: &mut HirdApp, rect: Rect, actions: &mut Vec<Action>) {
    let p = app.p;
    ui.painter().rect_filled(rect, radius::CONTROL, p.faint);
    // The bar itself is a surface; its buttons record their own hits.
    crate::anchors::record(ui.ctx(), "sidebar.bulk", crate::anchors::Anchor { visual: rect, hit: None, text: None });
    let cy = rect.top() + BAR_H / 2.0;
    let x0 = rect.left() + row::PAD_X;
    let close_r = Rect::from_min_size(pos2(rect.right() - row::ICON_HIT, cy - row::ICON_HIT / 2.0), egui::Vec2::splat(row::ICON_HIT));
    let close = ui.interact(close_r, egui::Id::unique("selection-bar-close"), Sense::click());
    ux_side::icon_action(ui.painter(), &p, close_r, ux_side::state(&close, "sidebar.selection.close"), icon::CLOSE);
    let small = |ui: &mut egui::Ui, x: f32, label: &str, id: &str| -> (egui::Response, f32) {
        let size = ux_side::small_size(ui, label);
        let r = Rect::from_min_size(pos2(x - hird_core::design::control::PAD_X_SMALL, cy - size.y / 2.0), size);
        let resp = ui.interact(r, egui::Id::unique(id), Sense::click());
        ux_side::small_button(ui, &p, r, ux_side::state(&resp, &format!("sidebar.selection.{label}")), label);
        (resp, r.right())
    };
    let caption = |ui: &egui::Ui, s: &str, w: f32| ux_side::elided(ui, s, &ux::font(text::CAPTION), p.text2, w);
    if app.ui.list_sel.is_empty() && app.client.bulk_report.is_none() {
        let Some(n) = app.client.move_notice.clone() else { return };
        use hird_core::moving::{UNDO, UNDO_HINT};
        let size = ux_side::quiet_size(ui, UNDO);
        let undo = Rect::from_min_size(pos2(close_r.left() - space::S - size.x, cy - size.y / 2.0), size);
        let g = caption(ui, &n.text, undo.left() - space::S - x0);
        ux_side::put(ui.painter(), g, x0, cy - text::CAPTION.line / 2.0, text::CAPTION.line, p.text2);
        let ub = ui.interact(undo, egui::Id::unique("move-notice-undo"), Sense::click());
        ub.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, UNDO));
        let anchor = "sidebar.move.undo";
        let painted = ux_side::quiet(ui, &p, undo, ux_side::state(&ub, anchor), UNDO);
        ux_side::record_visible(ui, anchor, painted);
        ux_side::record_visible(ui, "sidebar.move.dismiss", ux::Painted::same(close_r));
        close.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Dismiss"));
        if ub.on_hover_text(UNDO_HINT).clicked() {
            actions.push(Action::UndoMove);
        }
        if close.on_hover_text("Dismiss").clicked() {
            actions.push(Action::DismissMoveNotice);
        }
        return;
    }
    if app.ui.list_sel.is_empty() {
        let Some(r) = app.client.bulk_report.clone() else { return };
        ux::glyph(ui.painter(), pos2(x0 + row::SLOT / 2.0, cy), row::ICON, icon::WARNING, p.needs);
        let g = report_galley(ui, app, &r.text, rect.width());
        ui.painter().galley(pos2(x0 + row::SLOT + row::GAP, rect.top() + row::PAD_Y), g, p.text);
        ui.interact(Rect::from_min_max(rect.min, pos2(close_r.left(), rect.bottom())), egui::Id::unique("selection-bar-report"), Sense::hover()).on_hover_text(r.detail.join("\n"));
        if close.on_hover_text("Dismiss").clicked() {
            app.client.bulk_report = None;
        }
        return;
    }
    let n = app.ui.list_sel.len();
    let label = ux_side::galley(ui, &format!("{n} selected"), ux::font(text::CAPTION), p.text2);
    let mut x = ux_side::put(ui.painter(), label, x0, cy - text::CAPTION.line / 2.0, text::CAPTION.line, p.text2).right() + row::GAP * 2.0;
    let keys = app.ui.list_sel.in_order(&app.ui.list_order);
    let entries = if can_manage_orphans(app, &keys) {
        [
            ("Delete…", "selection-bar-delete", Action::OpenBulkDelete(keys.clone()), "Review Delete for the selected workers".into()),
            ("Keep", "selection-bar-keep", Action::KeepOrphans(keys, true), "Keep the selected workers in the thread list".into()),
        ]
    } else {
        [
            ("Archive", "selection-bar-archive", Action::OpenBulkArchive(keys.clone()), crate::commander::tip(app, "Archive the selected threads", Cmd::ArchiveSelected)),
            ("Mute", "selection-bar-mute", Action::OpenBulkMute(keys), crate::commander::tip(app, "Mute the selected threads", Cmd::MuteSelected)),
        ]
    };
    for (word, id, action, tip) in entries {
        if x + ux_side::small_size(ui, word).x > close_r.left() {
            break;
        }
        let (resp, right) = small(ui, x, word, id);
        if resp.on_hover_text(tip).clicked() {
            actions.push(action);
        }
        x = right + row::GAP;
    }
    if close.on_hover_text("Clear the selection (Esc)").clicked() {
        actions.push(Action::ClearSelection);
    }
}

/// The dialogs of target inboxes (P418), above every thread: no thread holds them. One 48 row
/// each — the needs-you mark, the title, "deployer · devbox" — that opens the dialog. Returns
/// where the list starts under them.
fn inbox_rows(ui: &mut egui::Ui, app: &HirdApp, side: Rect, top: f32, actions: &mut Vec<Action>) -> f32 {
    let p = app.p;
    let state = &app.client.state;
    let entries = state.inbox.needing_you();
    if entries.is_empty() {
        return top;
    }
    let mut y = top;
    for e in entries {
        let rect = Rect::from_min_size(pos2(side.left() + INSET, y), vec2(side.width() - INSET * 2.0, row::TWO));
        let resp = ui.interact(rect, egui::Id::unique(("inbox-row", e.request.request_id.to_string())), Sense::click());
        let target = state.target_name(e.target);
        let line = e.dialog.map_or_else(|| target.clone(), |dialog| format!("{} · {target}", dialog.source.name));
        let detail = e.dialog.map_or_else(|| hird_core::public_extension::ANSWER_ELSEWHERE.to_owned(),
            |dialog| hird_core::dialogs::source_line(dialog, &target));
        ux_side::caption_row(ui, &p, rect, ux::interaction(&resp), Mark::NeedsYou, hird_core::dialogs::inbox_title(&e.request), &line);
        if resp.on_hover_text(detail).clicked() {
            actions.push(Action::OpenInboxDialog(e.target.clone(), e.request.request_id.clone()));
        }
        y += row::TWO;
    }
    y + space::S
}

/// The thread menu (D109) as menu entries: a separator becomes a gap between groups, a row
/// with children a submenu (P629). `acts[i]` is row `i`'s action, `subs[i]` its children's.
pub(crate) fn thread_menu_entries(entries: &[MenuEntry], scope: &str) -> (Vec<Entry>, Vec<Option<MenuAction>>) {
    let (out, acts, _) = thread_menu_tree(entries, scope);
    (out, acts)
}

fn menu_row(i: &hird_core::thread_menu::MenuItem) -> MenuRow {
    let row = MenuRow { disabled: !i.enabled, danger: i.danger, reason: i.reason.map(str::to_owned), ..MenuRow::new(i.label).id(menu_action_id(i.action)) };
    match i.checked { Some(on) => row.checked(on), None => row }
}

/// [`thread_menu_entries`] with each submenu's actions.
pub(crate) fn thread_menu_tree(entries: &[MenuEntry], scope: &str) -> (Vec<Entry>, Vec<Option<MenuAction>>, Vec<Vec<MenuAction>>) {
    let mut out = Vec::new();
    let mut acts = Vec::new();
    let mut subs = Vec::new();
    for e in entries {
        match e {
            MenuEntry::Separator => {
                out.push(Entry::Gap);
                acts.push(None);
                subs.push(Vec::new());
            }
            MenuEntry::Item(i) => {
                let mut row = menu_row(i);
                row.submenu = i.children.iter().map(|c| Entry::Item(menu_row(c))).collect();
                out.push(Entry::Item(row));
                acts.push(Some(i.action));
                subs.push(i.children.iter().map(|c| c.action).collect());
            }
        }
    }
    out.push(Entry::Scope(scope.to_owned()));
    acts.push(None);
    subs.push(Vec::new());
    (out, acts, subs)
}

/// A thread-menu action's stable id: its name in camelCase (`copyId`, `takeOver`, `createPr`).
pub(crate) fn menu_action_id(a: MenuAction) -> String {
    let name = format!("{a:?}");
    let mut c = name.chars();
    c.next().map_or_else(String::new, |f| f.to_lowercase().chain(c).collect())
}

/// A row's context menu, attached to `resp`: opened by a right-click, Shift+F10 on the focused
/// row, or its `⋯` (which sets `app.ui.menu` first); one at a time. Returns whether it is open
/// (the row then keeps its hover colour, D108).
/// `scope` names it for the anchors (`sidebar.thread` wherever a thread row opens it: the
/// sidebar, the strip, the dock, the card).
/// `salt` names the surface the row is on (`side`, `strip`, `dock`, `card`): only the one that
/// opened the menu shows it.
#[allow(clippy::too_many_arguments, reason = "a row's menu needs the row and its surface")]
pub(crate) fn row_menu(ui: &egui::Ui, app: &mut HirdApp, key: &hird_core::ThreadKey, resp: &egui::Response, now: i64, scope: &str, salt: &str, actions: &mut Vec<Action>) -> bool {
    let shift_f10 = resp.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
    if resp.secondary_clicked() || shift_f10 {
        ux_side::set_menu_anchor(ui.ctx(), ux_side::opened_at(resp));
        ux_side::set_menu_owner(Some(salt));
        app.ui.menu = Some(Menu::Context(key.clone()));
    }
    let mut open = app.ui.menu == Some(Menu::Context(key.clone()));
    if !open || !ux_side::owns_menu(salt) {
        return false;
    }
    let p = app.p;
    let (entries, acts, subs) = thread_menu_tree(&thread_menu(&app.client.state, key, now), scope);
    let mut picked = None;
    ux_side::placed(ux_side::popup(egui::Popup::from_response(resp)), ux_side::menu_anchor(ui.ctx(), resp.rect))
        .kind(egui::PopupKind::Menu)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
        .show_surface("sidebar", |ui| {
            picked = ux_side::menu_body_path(ui, &p, egui::Id::unique(("thread-menu", salt, key.to_string())), &entries, 200.0, resp.id)
                .and_then(|path| match path[..] {
                    [i] => acts[i],
                    [i, j] => subs[i].get(j).copied(),
                    _ => None,
                });
        });
    if let Some(a) = picked {
        run_menu_action(app, ui.ctx(), key, a, actions);
    }
    if !open && app.ui.menu == Some(Menu::Context(key.clone())) {
        app.ui.menu = None;
        ux_side::set_menu_owner(None);
    }
    open
}

/// The hub's search results: one-line rows, then "More results" while there are pages left.
fn find_results(ui: &mut egui::Ui, app: &mut HirdApp, map: &AttentionMap, area: Rect, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(f) = app.client.state.find.clone() else { return };
    let conversations = sidebar_view::conversations::section(app);
    let inner = Rect::from_min_max(pos2(area.left() + INSET, area.top()), pos2(area.right() - INSET, area.bottom()));
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner).id_salt("find-list-scope"), |ui| {
        ui.set_clip_rect(area);
        egui::ScrollArea::vertical().id_salt("find-list").auto_shrink([false, false]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let w = ui.available_width();
            let caption = |ui: &mut egui::Ui, s: &str, c: egui::Color32| {
                let (r, _) = ui.allocate_exact_size(vec2(w, row::ONE), Sense::hover());
                ux_side::caption_label(ui, &p, r, s);
                let _ = c;
            };
            if let Some(e) = &f.error {
                let (r, _) = ui.allocate_exact_size(vec2(w, row::ONE), Sense::hover());
                ux_side::put(ui.painter(), ux_side::elided(ui, e, &ux::font(text::CAPTION), p.failed, w - row::PAD_X * 2.0), r.left() + row::PAD_X, r.top(), r.height(), p.failed);
            }
            caption(ui, &if f.loading && f.results.is_empty() { "Searching…".to_owned() } else { format!("Title or ID · {}", f.total) }, p.text2);
            for key in &f.results {
                let st = &app.client.state;
                let Some(s) = st.summary(key) else { continue };
                let (rect, resp) = ui.allocate_exact_size(vec2(w, row::ONE), Sense::click());
                let mark = hird_core::attention::display(st, map, key).mark;
                let machine = st.target_name(&key.target);
                let mut stt = ux::interaction(&resp);
                stt.selected = st.selected_thread() == Some(key);
                let painted = ux::line_row(ui, &p, rect, stt, &ux::LineRow { lead: ux::Lead::Mark(mark), label: &s.title, trailing: Some((&machine, None)), depth: 0 });
                ux_side::record_visible(ui, format!("sidebar.row.{key}"), painted);
                if resp.clicked() {
                    actions.push(Action::Open(key.clone()));
                }
                row_menu(ui, app, key, &resp, app.now(), "sidebar.thread", "side", actions);
            }
            if f.cursor.is_some() && !f.loading {
                let (rect, resp) = ui.allocate_exact_size(vec2(w, row::ONE), Sense::click());
                ux::disclosure_line(ui, &p, rect, ux::interaction(&resp), "More results");
                if resp.clicked() {
                    app.client.find_more();
                }
            }
            if let Some(section) = conversations {
                caption(ui, section.heading, p.text2);
                for hit in &section.rows {
                    conversation_row(ui, app, hit, actions);
                }
                if let Some(label) = section.more {
                    let (rect, resp) = ui.allocate_exact_size(vec2(w, row::ONE), Sense::click());
                    ux::disclosure_line(ui, &p, rect, ux::interaction(&resp), label);
                    if resp.clicked() {
                        app.client.find_text_more();
                    }
                }
                for line in section.notes {
                    caption(ui, &line, p.text2);
                }
            }
        });
    });
}

/// Stable focus by thread, even when another machine inserts newer hits above it.
fn conversation_row(ui: &mut egui::Ui, app: &mut HirdApp, hit: &sidebar_view::conversations::Row, actions: &mut Vec<Action>) {
    let p = app.p;
    let height = 2.0 * space::S + text::UI.line + 3.0 * text::CAPTION.line;
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
    let id = egui::Id::unique(("conversation-hit", &hit.key));
    let resp = ui.interact(rect, id, Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{} on {}", hit.title, hit.machine)));
    ux::reveal_focus(ui, id, rect);
    if resp.clicked() { actions.push(Action::Open(hit.key.clone())); }
    if !ui.is_rect_visible(rect) { return; }
    let mut st = ux::interaction(&resp);
    st.selected = hit.selected;
    let painter = ui.painter();
    ux::row_back(painter, &p, rect, st);
    let inner = rect.shrink2(vec2(row::PAD_X, space::S));
    let title = ux_side::elided(ui, &hit.title, &ux::font(text::UI), p.text, inner.width());
    let ink = ux_side::put(painter, title, inner.left(), inner.top(), text::UI.line, p.text);
    ux_side::record_visible(ui, format!("sidebar.conversation.{}", hit.key), Painted { visual: rect, hit: rect, text: Some(ink) });
    let font = ux::font(text::CAPTION);
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = inner.width();
    job.wrap.max_rows = 2;
    for span in &hit.snippet {
        let mut style = egui::TextFormat::simple(font.clone(), p.text2);
        style.line_height = Some(text::CAPTION.line);
        if span.matched {
            style.color = p.text;
            style.background = p.selection_bg;
        }
        job.append(&span.text, 0.0, style);
    }
    let snippet = ui.fonts_mut(|f| f.layout_job(job));
    let meta_top = inner.top() + text::UI.line + snippet.size().y;
    painter.galley(inner.left_top() + vec2(0.0, text::UI.line), snippet, p.text2);
    let meta = format!("{} · {}", hit.machine, hit.date);
    let meta = ux_side::elided(ui, &meta, &font, p.text2, inner.width());
    ux_side::put(painter, meta, inner.left(), meta_top, text::CAPTION.line, p.text2);
    ux::row_front(painter, &p, rect, st);
    row_menu(ui, app, &hit.key, &resp, app.now(), "sidebar.thread", "conversation", actions);
}

/// The footer (32): Settings (gear in the slot at 20) left; one labelled, focusable **Usage
/// and hub** button right, which opens a popover with every value — each account's windows
/// and resets, the hub and its targets, the outdated-components link, and in the demo "Play
/// the story".
fn footer(ui: &mut egui::Ui, app: &mut HirdApp, now: i64, rect: Rect, actions: &mut Vec<Action>) {
    let p = app.p;
    let label = ux_side::galley(ui, SETTINGS_LABEL, ux::font(text::UI), p.text);
    let settings = Rect::from_min_max(rect.min, pos2(rect.left() + (row::PAD_X + row::SLOT + row::GAP + label.size().x + row::PAD_X).ceil(), rect.bottom()));
    let resp = ui.interact(settings, egui::Id::unique("settings-button"), Sense::click()).on_hover_text(crate::commander::tip(app, SETTINGS_LABEL, Cmd::Settings));
    let st = ux_side::state(&resp, "sidebar.footer.settings");
    let painted = ux::line_row(ui, &p, settings, st, &ux::LineRow { lead: ux::Lead::None, label: "", trailing: None, depth: 0 });
    let a = ux::anatomy(settings, true, 0);
    ux::glyph(ui.painter(), a.lead.center(), row::ICON, icon::GEAR, p.text2);
    let t = ux_side::put(ui.painter(), label, a.text_x, a.line_top, text::UI.line, p.text);
    crate::anchors::record(ui.ctx(), "sidebar.footer.settings", Painted { text: Some(t), ..painted });
    if resp.clicked() {
        actions.push(Action::Settings(true));
    }
    // The cluster's plate starts where Settings' ends: 12 + 8 (more than 16) between the
    // label and the cluster's content.
    // Its content ends at width − 20 like every trailing item; the plate reaches 4 past it.
    let right = rect.right() - hird_core::design::usage::RIGHT_INSET;
    status(ui, app, now, Rect::from_min_max(pos2(settings.right(), rect.top()), pos2(right, rect.bottom())), actions);
}

/// The footer's right control, ending at `room`'s right edge (its content at width − 20); it
/// shrinks to the hub mark and the tightest bar when the whole does not fit.
pub(crate) const SAVED_VIEW_STATUS: &str = "Showing saved threads while updating";

fn status(ui: &mut egui::Ui, app: &mut HirdApp, now: i64, room: Rect, actions: &mut Vec<Action>) {
    let p = app.p;
    let panel = crate::limits_ui::panel(ui, app, now).unwrap_or_default();
    let usage = crate::limits_ui::usage(&panel);
    let hub = hub_footer(&app.client.state);
    let plan = ux_side::plan(ui, &usage, hub, room.width());
    let rect = Rect::from_min_max(pos2(room.right() - plan.width, room.top()), room.max);
    let resp = ui.interact(rect, egui::Id::unique("hub-status"), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, STATUS_LABEL));
    let popup_id = egui::Popup::default_response_id(&resp);
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let st = ux_side::or(ux_side::state(&resp, "sidebar.footer.status"), Interaction { open, ..Interaction::default() });
    let painted = ux_side::usage_cluster(ui, &p, rect, st, &usage, hub, &plan);
    crate::anchors::record(ui.ctx(), "sidebar.footer.status", painted);
    let resp = if app.startup_stale() {
        resp.on_disabled_hover_text(SAVED_VIEW_STATUS)
    } else {
        resp.on_hover_text(STATUS_LABEL)
    };
    let demo = show_status_popover(ui, app, &panel, &resp, None, actions);
    if demo {
        open_demo(ui.ctx(), app);
        egui::Popup::close_id(ui.ctx(), popup_id);
    }
    if app.demo.is_some() {
        demo_menu(ui, app, &resp, actions);
    }
}

/// The Usage and hub popover belongs to the same button in either sidebar mode.
pub(crate) fn show_status_popover(ui: &egui::Ui, app: &HirdApp, panel: &hird_core::limits::Panel, resp: &egui::Response, body: Option<Rect>, actions: &mut Vec<Action>) -> bool {
    let forced = app.ui.limits_tip_force.is_some();
    let mut popup = ux_side::popup(egui::Popup::from_toggle_button_response(resp))
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let layout = hird_core::sidebar::usage_popover(body.map(ux_side::surface_rect));
    popup = if let Some([x, y]) = layout.body_position {
        popup.at_position(pos2(x, y))
            .align(egui::RectAlign::BOTTOM_START).align_alternatives(&[]).gap(0.0)
    } else {
        ux_side::placed(popup, resp.rect)
    };
    if forced {
        popup = popup.open(true);
    }
    let mut demo = false;
    if let Some(shown) = popup.show_surface("sidebar", |ui| {
        ux_side::surface_frame(&app.p, space::S).show(ui, |ui| {
            ui.set_width(layout.content_width);
            if body.is_some() {
                let max_height = layout.max_content_height;
                ui.set_max_height(max_height);
                let shown = egui::ScrollArea::vertical().max_height(max_height).animated(false)
                    .min_scrolled_height(0.0).auto_shrink([false, true])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        let top = ui.cursor().top();
                        let demo = status_popover(ui, app, panel, resp.id, actions);
                        // The first menu action is below the readings. A pointer opening the
                        // surface should start at Usage, while keyboard navigation reveals its row.
                        if resp.clicked_by(egui::PointerButton::Primary) {
                            ui.scroll_to_rect(ui.min_rect().with_max_y(top), Some(egui::Align::TOP));
                        }
                        demo
                    });
                ux_side::scrollbar(ui, &app.p.on_raised(), shown.inner_rect, &shown, "menu.sidebar.usage.scroll");
                demo = shown.inner;
            } else {
                demo = status_popover(ui, app, panel, resp.id, actions);
            }
        });
    }) {
        crate::anchors::record(ui.ctx(), "menu.surface.sidebar.usage", crate::anchors::Anchor { visual: shown.response.rect, hit: None, text: None });
    }
    demo
}

/// The popover's content: each account (glyph, every window's bar and exact value, its
/// tooltip lines with resets and targets), the hub and each target, the outdated components,
/// and the demo's "Play the story". Returns whether "Play the story" was chosen.
pub(crate) fn status_popover(ui: &mut egui::Ui, app: &HirdApp, panel: &hird_core::limits::Panel, trigger: egui::Id, actions: &mut Vec<Action>) -> bool {
    // On the popover's raised surface.
    let p = app.p.on_raised();
    let w = ui.available_width().min(hird_core::design::usage::POPOVER);
    ui.set_width(w);
    ui.spacing_mut().item_spacing.y = 0.0;
    let line = |ui: &mut egui::Ui, s: &str, c: egui::Color32| {
        let g = ux_side::elided(ui, s, &ux::font(text::CAPTION), c, w - row::PAD_X * 2.0);
        let (r, _) = ui.allocate_exact_size(vec2(w, text::CAPTION.line), Sense::hover());
        ux_side::put(ui.painter(), g, r.left() + row::PAD_X, r.top(), r.height(), c);
    };
    let head = |ui: &mut egui::Ui, s: &str| {
        let (r, _) = ui.allocate_exact_size(vec2(w, hird_core::design::menu::HEADER), Sense::hover());
        let t = ux_side::put(ui.painter(), ux_side::galley(ui, s, ux::font(text::CAPTION), p.text2), r.left() + row::PAD_X, r.top(), r.height(), p.text2);
        ux_side::record_visible(ui, format!("menu.header.sidebar.usage.{}", s.to_lowercase()), crate::anchors::Anchor { visual: r, hit: None, text: Some(t) });
    };
    if !panel.groups.is_empty() {
        head(ui, USAGE_HEADING);
    }
    for g in &panel.groups {
        let (r, _) = ui.allocate_exact_size(vec2(w, row::ONE), Sense::hover());
        let a = ux::anatomy(r, true, 0);
        ux::provider_glyph(ui.painter(), a.lead.center(), row::ICON, g.kind.as_str(), g.stale, &p);
        let name = if g.account.is_empty() { g.kind.as_str() } else { &g.account };
        let who = ux_side::elided(ui, name, &ux::font(text::UI), p.text, a.right-a.text_x);
        ux_side::put(ui.painter(), who, a.text_x, a.line_top, text::UI.line, p.text);
        for (b, reset) in &g.windows {
            let (r, _) = ui.allocate_exact_size(vec2(w, text::UI.line), Sense::hover());
            let right = r.right() - row::PAD_X;
            let x = r.left() + row::PAD_X;
            let amount = format!("{}%",b.percent);
            let c = if b.near { p.failed } else { p.text };
            let number = ux_side::galley(ui,&amount,ux::font(text::UI),c);
            let meter_x = right-number.size().x-40.0;
            let label = ux_side::elided(ui,&b.label,&ux::font(text::UI),p.text,(meter_x-x-row::GAP).max(0.0));
            ux_side::put(ui.painter(),label,x,r.top(),r.height(),p.text);
            let u = ux_side::Usage { kind: g.kind.as_str(), percent: b.percent, segments: b.segments, text: &b.text, stale: g.stale };
            ux_side::usage_bar(ui.painter(), &p, meter_x, r.center().y, &u);
            ux_side::put_right(ui.painter(),number,right,r.top(),r.height(),c);
            line(ui,reset,p.text2);
        }
        for source in &g.sources { line(ui,source,p.text2); }
        ui.add_space(space::S);
    }
    let f = hub_footer(&app.client.state);
    head(ui, HUB_HEADING);
    let (r, _) = ui.allocate_exact_size(vec2(w, row::ONE), Sense::hover());
    let a = ux::anatomy(r, true, 0);
    ux::glyph(ui.painter(), a.lead.center(), row::ICON, if f.reachable { icon::CONNECTED } else { icon::DISCONNECTED }, if f.reachable { p.text2 } else { p.failed });
    let hub = f.label();
    ux_side::put(ui.painter(), ux_side::galley(ui, hub, ux::font(text::UI), p.text), a.text_x, a.line_top, text::UI.line, p.text);
    let sync = f.counts();
    let cap = ux::font(text::CAPTION);
    ux_side::put_symbols(ui, &sync, &cap, p.text2, a.right - ux_side::symbols_width(ui, &sync, &cap), a.line_top, text::UI.line);
    for target in footer_targets(&app.client.state) {
        line(ui, &target, p.text2);
    }
    let n = hird_core::components::outdated(&app.client.state, crate::BUILD);
    let (what, entries): (Vec<_>, Vec<_>) = footer_actions(n, app.demo.is_some()).map(|(action, label, reason)| (
        action, Entry::Item(MenuRow { reason: reason.map(str::to_owned), ..MenuRow::new(label).id(action.id()) }),
    )).unzip();
    let mut demo = false;
    if !entries.is_empty() {
        ui.add_space(space::S);
        match ux_side::menu_list(ui, &p, egui::Id::unique("status-popover-actions"), &entries, w, trigger).map(|i| what[i]) {
            Some(FooterAction::Updates) => {
                actions.push(Action::Settings(true));
                actions.push(Action::SettingsPage(hird_core::settings::Page::About));
            }
            Some(FooterAction::Demo) => demo = true,
            None => {}
        }
    }
    demo
}

pub(crate) fn search_field_id() -> egui::Id {
    egui::Id::unique("sidebar-search-field")
}

/// The search field (32, inset 8): the search glyph in the slot at 20, `Search…`, and inside
/// its right end Order and Group — or, while there is text, a clear `×` in their place. Esc
/// in the field clears it.
fn search_field(ui: &mut egui::Ui, app: &mut HirdApp, rect: Rect, enabled: bool) {
    let p = app.p;
    ui.painter().rect_filled(rect, radius::CONTROL, p.faint);
    let a = ux::anatomy(rect, true, 0);
    let slot = Rect::from_center_size(pos2(a.lead.center().x, rect.center().y), egui::Vec2::splat(row::SLOT));
    ux::glyph(ui.painter(), slot.center(), row::ICON, icon::SEARCH, p.text2);
    let has_text = !app.ui.search.is_empty();
    let hit = |i: f32| Rect::from_min_size(pos2(rect.right() - row::ICON_HIT * i, rect.top()), egui::Vec2::splat(row::ICON_HIT));
    let icons_left = if !enabled {
        rect.right()
    } else if has_text {
        hit(1.0).left()
    } else {
        hit(2.0).left()
    };
    let edit = Rect::from_min_max(pos2(a.text_x, rect.center().y - text::UI.line / 2.0), pos2(icons_left - space::XS, rect.center().y + text::UI.line / 2.0));
    // Esc clears the query and keeps the caret in the field. egui drops a text field's focus
    // on Esc before the pass reaches it, so the focus the field had last pass decides.
    let had_focus = egui::Id::unique("sidebar-search-had-focus");
    let focused_before = ui.ctx().data(|d| d.get_temp::<bool>(had_focus)).unwrap_or(false);
    if focused_before && !app.ui.search.is_empty() && !crate::ux_dialog::any_open(ui.ctx()) && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        app.ui.search.clear();
        app.ui.focus_search = true;
    }
    let te = egui::TextEdit::singleline(&mut app.ui.search)
        .id(search_field_id())
        .interactive(enabled)
        .frame(egui::Frame::NONE)
        .margin(egui::Margin::ZERO)
        .font(ux::font(text::UI))
        .text_color(p.text)
        .hint_text(egui::RichText::new("Search…").font(ux::font(text::UI)).color(p.text2))
        .align(egui::Align2::LEFT_CENTER)
        .desired_width(edit.width());
    let r = ui.put(edit, te);
    let focused_now = r.has_focus();
    ui.ctx().data_mut(|d| d.insert_temp(had_focus, focused_now));
    if app.ui.focus_search {
        r.request_focus();
        app.ui.focus_search = false;
    }
    let focused = r.has_focus() || ux_side::forced("sidebar.search").focused;
    if focused {
        ux::focus_ring(ui.painter(), rect, p.focus);
    }
    // Its text box: the ink of what is drawn, the query or the placeholder.
    let shown = if app.ui.search.is_empty() { "Search…" } else { app.ui.search.as_str() };
    let g = ux_side::galley(ui, shown, ux::font(text::UI), p.text);
    let ink = Rect::from_min_size(pos2(edit.left(), rect.center().y - g.size().y / 2.0), vec2(g.size().x.min(edit.width()), g.size().y));
    crate::anchors::record(ui.ctx(), "sidebar.search", Painted { visual: rect, hit: rect, text: Some(ink) });
    if !enabled {
        return;
    }
    if has_text {
        let b = hit(1.0);
        let resp = ui.interact(b, egui::Id::unique("search-clear"), Sense::click()).on_hover_text("Clear the search (Esc)");
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Clear the search"));
        let painted = ux_side::icon_action(ui.painter(), &p, b, ux_side::state(&resp, "sidebar.search.clear"), icon::CLOSE);
        crate::anchors::record(ui.ctx(), "sidebar.search.clear", painted);
        if resp.clicked() {
            app.ui.search.clear();
            app.ui.focus_search = true;
        }
        return;
    }
    // The grouping button at the right end of the field, the ordering one before it (D116).
    let b = hit(1.0);
    let resp = ui.interact(b, egui::Id::unique("grouping-button"), Sense::click()).on_hover_text("Group");
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Group"));
    let st = ux_side::or(ux_side::state(&resp, "sidebar.search.group"), Interaction { open: app.ui.menu == Some(Menu::Grouping), ..Interaction::default() });
    let painted = ux_side::icon_action(ui.painter(), &p, b, st, icon::GROUP);
    crate::anchors::record(ui.ctx(), "sidebar.search.group", painted);
    if resp.clicked() {
        app.ui.toggle_menu(Menu::Grouping);
    }
    let mut open = app.ui.menu == Some(Menu::Grouping);
    // The menu's copy, order and ids come from core (hird_core::sidebar_menus).
    let entries = ux_side::entries_from(&hird_core::sidebar_menus::group_menu(&app.ui.grouping));
    ux_side::placed(ux_side::popup(egui::Popup::from_response(&resp)), resp.rect).kind(egui::PopupKind::Menu).open_bool(&mut open).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show_surface("sidebar", |ui| {
        if let Some(id) = ux_side::menu_body(ui, &p, egui::Id::unique("grouping-menu"), &entries, 200.0, resp.id).and_then(|i| ux_side::chosen_id(&entries, i)) {
            hird_core::sidebar_menus::apply_group(&mut app.ui.grouping, id);
        }
    });
    if !open && app.ui.menu == Some(Menu::Grouping) {
        app.ui.menu = None;
    }
    let b = hit(2.0);
    let resp = ui.interact(b, egui::Id::unique("ordering-button"), Sense::click()).on_hover_text("Order");
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Order"));
    let st = ux_side::or(ux_side::state(&resp, "sidebar.search.order"), Interaction { open: app.ui.menu == Some(Menu::Ordering), ..Interaction::default() });
    let painted = ux_side::icon_action(ui.painter(), &p, b, st, icon::ORDER);
    crate::anchors::record(ui.ctx(), "sidebar.search.order", painted);
    if resp.clicked() {
        app.ui.toggle_menu(Menu::Ordering);
    }
    let mut open = app.ui.menu == Some(Menu::Ordering);
    let entries = ux_side::entries_from(&hird_core::sidebar_menus::order_menu(&app.ui.ordering, &app.ui.bindings.label(Cmd::RunningOnly)));
    ux_side::placed(ux_side::popup(egui::Popup::from_response(&resp)), resp.rect).kind(egui::PopupKind::Menu).open_bool(&mut open).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show_surface("sidebar", |ui| {
        if let Some(id) = ux_side::menu_body(ui, &p, egui::Id::unique("ordering-menu"), &entries, 290.0, resp.id).and_then(|i| ux_side::chosen_id(&entries, i)) {
            hird_core::sidebar_menus::apply_order(&mut app.ui.ordering, id);
        }
    });
    if !open && app.ui.menu == Some(Menu::Ordering) {
        app.ui.menu = None;
    }
}

/// A section header (G1, 32): the whole header toggles (an empty group does not); right-click,
/// Shift+F10 or its `⋯` opens its menu (D138).
fn orphan_section_actions(app: &HirdApp, section: &Section) -> bool {
    section.kind == SectionKind::UnplacedWorkers && section.count > 0 && app.client.state.hub.thread_family_delete
}

fn can_manage_orphans(app: &HirdApp, keys: &[ThreadKey]) -> bool {
    let state = &app.client.state;
    !keys.is_empty() && state.hub.thread_family_delete && keys.iter().all(|key|
        hird_core::worker_family::is_orphan(state, key) && !hird_core::worker_family::kept(state, key))
}

fn header(ui: &mut egui::Ui, app: &mut HirdApp, s: &Section, rect: Rect, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(h) = &s.header else { return };
    let has_rows = s.count > 0 || !s.visible_rows().is_empty();
    let can_toggle = can_toggle_section(app, s) && has_rows;
    let menu = Menu::Header(s.id.clone());
    let discovery = app.client.state.header_discovery(h);
    let has_disclosure = s.discovery.as_ref().is_some_and(|d| d.count > 0);
    let has_menu = h.temporary || h.project.is_some() || discovery.is_some() || orphan_section_actions(app, s)
        || matches!(s.kind, SectionKind::Project(_)) || matches!(s.kind, SectionKind::Machine(_)) && h.identity.is_some()
        || !s.unseen_keys.is_empty()
        || (matches!(s.kind, SectionKind::Group | SectionKind::Pinned)
            && (has_rows || has_disclosure || !s.action_keys().is_empty()));
    let anchor = format!("sidebar.group.{}", s.id);
    let Some(view) = hird_core::row_view::header(s, can_toggle) else { return };
    let name = view.name.as_str();
    // The project's icon leads its own heading; a machine or worktree under it does not repeat it.
    let under_project = app.ui.grouping.project && head_depth(app, s) > 0;
    let machine_head = hird_core::sidebar::heading_names_machine(app.ui.grouping, s);
    let icon_project = if under_project || machine_head { None } else { h.icon.as_deref().or(h.project.as_deref()) };
    // Grouped by tag: the tag's colour where a project's icon would be, its description on hover.
    let tag = h.tag.as_deref().and_then(|id| app.client.state.tag(id)).map(|t| (t.rgb(), t.description.clone()));
    let g = ux_side::GroupHead {
        name,
        project_icon: icon_project.is_some() || tag.is_some() || machine_head,
        count: view.count,
        toggles: view.toggles,
        expanded: !view.folded,
        temporary: view.temporary,
        target: &view.target,
        connection: None,
        older: view.older,
        retry: view.retry,
        menu: has_menu,
    };
    let id = if has_disclosure || matches!(s.kind, SectionKind::DiscoveredProjects | SectionKind::DiscoveredSessions) {
        egui::Id::unique(("header-disclosure", s.id.as_str()))
    } else {
        egui::Id::unique(("header", s.id.as_str()))
    };
    let resp = ux::interact(ui, rect, id, if has_menu || can_toggle { Sense::click() } else { Sense::hover() });
    let mut st = ux_side::state(&resp, &anchor);
    st.open |= app.ui.menu == Some(menu.clone());
    let more_id = id.with("more");
    let more_hit = ux_side::group_more_hit(ui, rect, &g);
    let more_hot = ui.rect_contains_pointer(rect) || ui.memory(|m| m.has_focus(more_id));
    let painted = ux_side::group_head(ui, &p, rect, st, &g, more_hot);
    // A machine's heading is told apart by its monitor in the icon slot, not by a rule
    // (sections are separated by space and a small heading, never by lines).
    if machine_head {
        let a = ux::anatomy(rect, false, 0);
        let c = egui::pos2(a.text_x + row::ICON / 2.0, a.line_top + text::UI.line / 2.0);
        ux::glyph(&crate::icons::soft(ui.painter()), c, row::ICON, icon::MONITOR, p.text2);
    }
    if let Some(project) = icon_project.and_then(|id| app.client.state.project(id)) {
        let a = ux::anatomy(rect, false, 0);
        let icon = Rect::from_min_size(egui::pos2(a.text_x, rect.center().y - 8.0), egui::Vec2::splat(16.0));
        crate::project_icons::paint_project(ui, app, icon, &project.id, &project.name);
    }
    // Grouped by tag: the tag's colour where a project's icon would be; its description on hover.
    if let Some(([r, g, b], description)) = &tag {
        let a = ux::anatomy(rect, false, 0);
        let centre = egui::pos2(a.text_x + 8.0, rect.center().y);
        ui.painter().circle_filled(centre, 5.0, egui::Color32::from_rgb(*r, *g, *b));
        if !description.is_empty() {
            let _ = resp.clone().on_hover_text(description.as_str());
        }
    }
    // Its Retry (an offline machine's group): the word's hit, as the state sheet records it.
    if let Some(r) = painted.retry {
        ux_side::record_visible(ui, format!("{anchor}.retry"), Painted { visual: r, hit: r, text: None });
    }
    // A header that neither toggles nor has a menu is a label.
    if can_toggle || has_menu {
        ux_side::record_visible(ui, &anchor, painted.whole);
    } else {
        ux_side::record_visible(ui, &anchor, ux_side::passive(painted.whole));
    }
    if let Some(word) = &view.connection_detail {
        let _ = resp.clone().on_hover_text(match &h.machine {
            Some(m) => format!("{m} · {word}"),
            None => word.clone(),
        });
    }
    if can_toggle {
        let label = format!("{} {name}", if s.collapsed { "Expand" } else { "Collapse" });
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, !s.collapsed, &label));
        #[cfg(feature = "desktop")]
        if has_disclosure || matches!(s.kind, SectionKind::DiscoveredProjects | SectionKind::DiscoveredSessions) {
            ui.ctx().accesskit_node_builder(id, |node| node.set_expanded(!s.collapsed));
        }
    }
    let more = more_hit.map(|hit| {
        ux::interact(ui, hit, more_id, Sense::click()).on_hover_text("More actions")
    });
    if let Some(response) = &more {
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "More actions"));
        if let Some(hit) = painted.more {
            ux_side::record_visible(ui, format!("{anchor}.more"), Painted { visual: hit, hit, text: None });
        }
        if response.has_focus() && ux_side::last_input_was_key(ui.ctx()) {
            ux::focus_ring(ui.painter(), response.rect, p.focus);
        }
    }
    if let Some(r) = painted.retry {
        let rr = ux::interact(ui, r, id.with("retry"), Sense::click()).on_hover_text("Connect again");
        if rr.has_focus() {
            ux::focus_ring(ui.painter(), r, p.focus);
        }
        if rr.clicked()
            && let Some(target) = header_retry_target(&app.client.state, s)
        {
            actions.push(Action::Retry(target.clone()));
        }
    }
    if let Some(more) = more.as_ref().filter(|response| response.clicked()) {
        ux_side::set_menu_anchor(ui.ctx(), more.rect);
        app.ui.toggle_menu(menu.clone());
    } else if can_toggle && resp.clicked() {
        toggle_section(app, s);
        ui.ctx().request_repaint();
    }
    if has_menu {
        let focused = resp.has_focus() || ui.memory(|m| m.has_focus(more_id));
        let shift_f10 = focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
        if resp.secondary_clicked() || shift_f10 {
            ux_side::set_menu_anchor(ui.ctx(), ux_side::opened_at(&resp));
            app.ui.menu = Some(menu);
        }
        header_menu(app, s, h, &resp, false, actions);
    }
}

/// A section header's menu (D138): Archive all (N)…, Mute all… over the rows listed in the
/// section now (filters and "Show only running" apply), with the same confirmation and
/// skipping as a selection; a temporary project's starts with Create project… and Dismiss all.
pub(crate) fn strip_has_section_actions(app: &HirdApp, s: &Section, h: &hird_core::sidebar::Header) -> bool {
    orphan_section_actions(app, s) || h.temporary || s.discovery.as_ref().is_some_and(|d| d.count > 0)
        || app.client.state.header_discovery(h).is_some_and(|(_, enable, _)| enable)
}

pub(crate) fn header_menu(app: &mut HirdApp, s: &Section, h: &hird_core::sidebar::Header, resp: &egui::Response, strip: bool, actions: &mut Vec<Action>) {
    let compact = strip && !strip_has_section_actions(app, s, h);
    let menu = Menu::Header(if strip { format!("strip:{}", s.id) } else { s.id.clone() });
    let mut open = app.ui.menu == Some(menu.clone());
    if !open || app.ui.header_menu_drawn {
        return;
    }
    app.ui.header_menu_drawn = true;
    let p = app.p;
    let keys = s.action_keys();
    let new_thread = new_thread_in_section(app, s);
    let discovery = app.client.state.header_discovery(h);
    // (entry, what it does)
    enum Do {
        New,
        MarkRead,
        Create,
        Dismiss,
        Archive,
        Mute,
        Delete,
        Keep,
        Discovery,
        DiscoveredSessions,
        Older,
        OlderResult(ThreadKey),
        Registration(String, bool),
    }
    let mut entries = Vec::new();
    let mut does = Vec::new();
    let mut push = |e: Entry, d: Option<Do>| {
        entries.push(e);
        does.push(d);
    };
    if new_thread.is_some() {
        push(Entry::Item(MenuRow::new("New Thread").id("section.newThread")), Some(Do::New));
    }
    if !compact && h.temporary {
        push(Entry::Item(MenuRow::new("Create project…").id("section.createProject")), Some(Do::Create));
        // Hide every thread of this folder in the window ("Show dismissed" lists them again).
        push(Entry::Item(MenuRow::new("Dismiss all").id("section.dismissAll")), Some(Do::Dismiss));
        if !s.unseen_keys.is_empty() || !keys.is_empty() {
            push(Entry::Gap, None);
        }
    }
    if !s.unseen_keys.is_empty() {
        push(Entry::Item(MenuRow::new(hird_core::sidebar::MARK_ALL_READ).id("section.markAllRead")), Some(Do::MarkRead));
    }
    if !compact {
        if !keys.is_empty() && orphan_section_actions(app, s) {
            let delete = MenuRow { danger: true, ..MenuRow::new(format!("Delete all ({})…", keys.len())).id("section.deleteAll") };
            push(Entry::Item(delete), Some(Do::Delete));
            push(Entry::Item(MenuRow::new("Keep all as threads").id("section.keepAll")), Some(Do::Keep));
        } else if matches!(s.kind, SectionKind::Group | SectionKind::Pinned) && !keys.is_empty() {
            push(Entry::Item(MenuRow::new(format!("Archive all ({})…", keys.len())).id("section.archiveAll")), Some(Do::Archive));
            push(Entry::Item(MenuRow::new("Mute all…").id("section.muteAll")), Some(Do::Mute));
        }
        if let Some(sessions) = s.discovery.as_ref().filter(|d| d.count > 0) {
            let label = sidebar_discovery::session_label(sessions.count, sessions.revealed);
            push(Entry::Item(MenuRow::new(label).id("section.discovered")), Some(Do::DiscoveredSessions));
        }
    }
    let older = (app.ui.grouping.show_older && !matches!(s.kind, SectionKind::Project(_)))
        .then(|| OlderScope::from_header(&app.client.state, h)).flatten();
    if let Some(scope) = &older {
        let page = app.client.state.sidebar_older.get(scope);
        let unsupported = sidebar_discovery::older_unsupported(&app.client.state, scope);
        if strip && let Some(page) = page {
            for summary in &page.rows {
                let key = ThreadKey::new(scope.target.clone(), summary.id.clone());
                let label = if summary.title.trim().is_empty() { summary.id.to_string() } else { summary.title.clone() };
                push(Entry::Item(MenuRow::new(label).id(format!("section.older.{key}"))), Some(Do::OlderResult(key)));
            }
            let (status, reason) = if unsupported {
                (None, None)
            } else if page.loading {
                (Some(sidebar_discovery::LOADING_OLDER), None)
            } else if let Some(error) = &page.error {
                (Some(sidebar_discovery::OLDER_FAILED), Some(error.reason.clone()))
            } else if page.loaded && page.rows.is_empty() {
                (Some(sidebar_discovery::NO_OLDER), None)
            } else { (None, None) };
            if let Some(label) = status {
                let item = MenuRow {
                    disabled: true, detail: reason.clone(), reason,
                    ..MenuRow::new(label).id("section.olderStatus")
                };
                push(Entry::Item(item), None);
            }
        }
        if unsupported {
            push(Entry::Item(MenuRow {
                disabled: true,
                ..MenuRow::new(sidebar_discovery::OLDER_UNSUPPORTED).id("section.olderUnsupported")
            }), None);
        } else if let Some(label) = sidebar_discovery::older_menu_label(&app.client.state, scope) {
            let mut item = MenuRow::new(label).id("section.showOlder");
            if let Some(reason) = sidebar_discovery::older_unavailable(&app.client.state, scope) {
                item.disabled = true;
                item.detail = Some(reason.into());
                item.reason = Some(reason.into());
            }
            push(Entry::Item(item), Some(Do::Older));
        }
    }
    // One registration's own items, on its machine (cross-machine-projects): Change folder…,
    // Defaults… (P628). They open Settings → Projects' editor for that registration.
    let grouping = app.ui.grouping;
    let registration_items = !compact && (matches!(s.kind, SectionKind::Machine(_))
        || s.kind == SectionKind::Group && grouping.machine && !grouping.worktree);
    if registration_items && let Some(project) = h.project.as_deref().and_then(|id| app.client.state.project(id)) {
        let id = project.id.clone();
        let folder = project.change_folder_supported;
        let defaults = hird_core::project_defaults::plate(project).is_some();
        if folder || defaults {
            push(Entry::Gap, None);
        }
        if folder {
            push(Entry::Item(MenuRow::new("Change folder…").id("section.changeFolder")), Some(Do::Registration(id.clone(), false)));
        }
        if defaults {
            push(Entry::Item(MenuRow::new(hird_core::project_defaults::MENU_ITEM).id("section.defaults")), Some(Do::Registration(id, true)));
        }
    }
    // A user project's thread discovery (P428), last.
    if !compact && let Some((label, resumes, _)) = &discovery {
        if !keys.is_empty() || new_thread.is_some() || !s.unseen_keys.is_empty() {
            push(Entry::Gap, None);
        }
        if *resumes {
            push(Entry::Section {
                id: "discovery-paused".into(),
                label: hird_core::projects::DISCOVERY_PAUSED.into(),
            }, None);
        }
        push(Entry::Item(MenuRow::new(*label).id("section.discovery")), Some(Do::Discovery));
    }
    push(Entry::Scope("sidebar.group-context".into()), None);
    let mut picked = None;
    ux_side::placed(ux_side::popup(egui::Popup::from_response(resp)), crate::ux_side::menu_anchor(&resp.ctx, resp.rect))
        .kind(egui::PopupKind::Menu)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
        .show_surface("sidebar", |ui| {
            let id = if strip { "strip-group-menu" } else { "header-menu" };
            let width = if compact { 180.0 } else { 200.0 };
            picked = ux_side::menu_body(ui, &p, egui::Id::unique((id, s.id.as_str())), &entries, width, resp.id);
        });
    let mut create = None;
    match picked.and_then(|i| does[i].as_ref()) {
        Some(Do::New) => actions.extend(new_thread),
        Some(Do::MarkRead) => actions.push(Action::MarkRead(s.unseen_keys.clone())),
        Some(Do::Create) => create = h.folder.clone(),
        Some(Do::Dismiss) => actions.extend(keys.iter().map(|k| Action::Dismiss(k.clone(), true))),
        Some(Do::Archive) => actions.push(Action::OpenBulkArchive(keys.clone())),
        Some(Do::Mute) => actions.push(Action::OpenBulkMute(keys.clone())),
        Some(Do::Delete) => actions.push(Action::OpenBulkDelete(keys.clone())),
        Some(Do::Keep) => actions.push(Action::KeepOrphans(keys.clone(), true)),
        Some(Do::DiscoveredSessions) => toggle_discovered_sessions(app, s),
        Some(Do::Older) => {
            if let Some(scope) = older {
                app.ui.collapsed_groups.remove(&s.id);
                if !strip {
                    app.ui.sidebar_older_reveal = Some(scope.clone());
                }
                app.client.fetch_sidebar_older(scope);
                app.persist_prefs();
                if strip {
                    open = true;
                    app.ui.menu = Some(menu.clone());
                }
            }
        }
        Some(Do::OlderResult(key)) => {
            if let Some(scope) = older && app.client.admit_sidebar_older(&scope, key) {
                actions.push(Action::Open(key.clone()));
            }
        }
        Some(Do::Registration(id, defaults)) => {
            if crate::settings::projects::edit_registration(app, id, *defaults) {
                actions.push(Action::SettingsPage(hird_core::settings::Page::Projects));
            }
        }
        Some(Do::Discovery) => {
            if let Some((_, on, id)) = &discovery {
                actions.push(Action::ProjectDiscovery(id.clone(), *on));
            }
        }
        None => {}
    }
    if let Some((target, folder)) = create {
        app.ui.create_project = Some(create_project_for(app, &target, &folder));
    }
    if !open && app.ui.menu == Some(menu) {
        app.ui.menu = None;
    }
}

/// The bottom bar's height with one line: a surface holding controls, a control row with the
/// menu's padding above and below (32 + 2 × 4).
const BAR_H: f32 = control::HEIGHT + hird_core::design::menu::PAD * 2.0;

/// The bulk report's text, wrapped to the bar.
fn report_galley(ui: &egui::Ui, app: &HirdApp, text: &str, width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), ux::font(text::CAPTION), app.p.text, (width - row::PAD_X * 2.0 - row::SLOT - row::GAP - row::ICON_HIT).max(40.0));
    job.wrap.max_rows = 3;
    ui.fonts_mut(|f| f.layout_job(job))
}


/// Rows being dragged to another group (D144): the group under the pointer is outlined when
/// the rows can move there, and a small label beside the pointer says what dropping does —
/// "Move to api" — or why not, with the not-allowed cursor ("A thread cannot move to another
/// machine"). Releasing moves them: at once with an Undo in the bar, or through the Move
/// dialog when a working directory would change. Esc cancels.
fn drag_overlay(ui: &egui::Ui, app: &mut HirdApp, secs: &[Section], tint: &egui::Painter, drop_fill: egui::layers::ShapeIdx, actions: &mut Vec<Action>) {
    let Some(drag) = app.ui.drag.clone() else { return };
    let ctx = ui.ctx().clone();
    let p = app.p;
    let forced = drag.force_over.is_some();
    if !forced && !crate::ux_dialog::any_open(&ctx) && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        app.ui.drag = None;
        return;
    }
    let pointer = ctx.input(|i| i.pointer.latest_pos());
    let over = drag.force_over.clone().or_else(|| pointer.and_then(|pt| app.ui.drop_zones.iter().find(|(_, r)| r.contains(pt)).map(|(id, _)| id.clone())));
    let zone = over.as_ref().and_then(|id| app.ui.drop_zones.iter().find(|(z, _)| z == id).map(|(_, r)| *r));
    let st = &app.client.state;
    let verdict = over.as_ref().and_then(|id| secs.iter().find(|s| &s.id == id)).map_or(hird_core::moving::Drop::Nothing, |s| hird_core::moving::drop_on(st, app.ui.grouping, s, &drag.keys));
    let ghost = hird_core::moving::drag_ghost(st, &drag.keys, &verdict);
    let p = p.on_panel();
    if let (hird_core::moving::Drop::Move { .. }, Some(z)) = (&verdict, zone) {
        tint.set(drop_fill, egui::Shape::rect_filled(z, radius::CARD, p.selected));
        crate::anchors::record_visible(&ctx, tint.clip_rect(), "sidebar.move.destination", crate::anchors::Anchor { visual: z, hit: Some(z), text: None });
    }
    ctx.set_cursor_icon(if ghost.refused { egui::CursorIcon::NotAllowed } else { egui::CursorIcon::Grabbing });
    let at = match (forced, pointer, zone) {
        (true, _, Some(z)) => z.right_top() + vec2(space::S, space::XL),
        (_, Some(pt), _) => pt + vec2(space::M, space::M),
        _ => return,
    };
    let win = ctx.content_rect().shrink(space::S);
    let limit = win.width().min(hird_core::design::moving::PREVIEW_MAX_WIDTH) - space::M * 2.0;
    let slot = if ghost.refused { text::CAPTION.size + space::S } else { 0.0 };
    let title = crate::ux_dialog::wrapped(ui, &ghost.title, text::UI, p.text, limit);
    let hint = ghost.hint.as_ref().map(|hint| crate::ux_dialog::wrapped(ui, hint, text::CAPTION, p.text2, limit - slot));
    let w = title.size().x.max(hint.as_ref().map_or(0.0, |g| g.size().x + slot)) + space::M * 2.0;
    let h = space::M * 2.0 + title.size().y + hint.as_ref().map_or(0.0, |g| g.size().y + space::XS);
    let at = pos2(at.x.clamp(win.left(), (win.right() - w).max(win.left())), at.y.clamp(win.top(), (win.bottom() - h).max(win.top())));
    let card = Rect::from_min_size(at, vec2(w, h));
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("sidebar-drag")));
    painter.add(ux::shadow(&p, hird_core::design::depth::MENU).as_shape(card, egui::CornerRadius::from(radius::CARD)));
    painter.rect_filled(card, radius::CARD, p.raised);
    let inner = card.shrink(space::M);
    let title_rect = Rect::from_min_size(inner.min, title.size());
    painter.galley(inner.min, title, p.text);
    let text_rect = if let Some(g) = hint {
        let top = title_rect.bottom() + space::XS;
        if ghost.refused {
            ux::glyph(&painter, pos2(inner.left() + text::CAPTION.size / 2.0, top + text::CAPTION.line / 2.0), text::CAPTION.size, icon::BLOCKED, p.failed);
        }
        let at = pos2(inner.left() + slot, top);
        let hint_rect = Rect::from_min_size(at, g.size());
        painter.galley(at, g, p.text2);
        title_rect.union(hint_rect)
    } else { title_rect };
    crate::anchors::record_visible(&ctx, win, "sidebar.move.ghost", crate::anchors::Anchor {
        visual: card,
        hit: (!ghost.hit_test_transparent).then_some(card),
        text: Some(text_rect),
    });
    crate::anchors::surface(&ctx, painter.layer_id(), "sidebar.move.ghost", "sidebar", card, crate::anchors::OverlayPolicy::PaintOnly);
    if forced {
        return;
    }
    if ctx.input(|i| i.pointer.primary_released()) {
        app.ui.drag = None;
        if let hird_core::moving::Drop::Move { keys, to, label, confirm } = verdict {
            if confirm {
                actions.push(Action::OpenMove(keys, Some(to)));
            } else {
                let notice = hird_core::moving::notice(&app.client.state, &keys, &label);
                actions.push(Action::Move(keys.into_iter().map(|k| (k, to.clone())).collect(), Some(notice)));
            }
        }
    }
}

/// A dialog or the Commander is open: the list's keys are not the list's then.
fn modal_open(app: &HirdApp) -> bool {
    let u = &app.ui;
    u.commander.is_some()
        || app.client.family_archive_review.is_some()
        || app.client.family_archive_report.is_some()
        || u.mute.is_some()
        || u.archive.is_some()
        || u.bulk_archive.is_some()
        || u.move_dialog.is_some()
        || u.delete.is_some()
        || u.rename.is_some()
        || u.fork.is_some()
        || u.create_project.is_some()
        || u.folder_picker.is_some()
        || u.quit_confirm
}

/// The list's keys (D138), with focus in the list: Ctrl+A selects every listed row,
/// Shift+Up/Down extend the selection, Esc clears it. A press elsewhere, or a text field
/// taking the caret, moves focus out of the list.
fn list_keys(ctx: &egui::Context, app: &mut HirdApp, order: &[hird_core::ThreadKey]) {
    if let Some(pt) = ctx.input(|i| if i.pointer.any_pressed() { i.pointer.interact_pos() } else { None }) {
        app.ui.list_focus = app.ui.list_rect.is_some_and(|r| r.contains(pt));
    }
    if ctx.text_edit_focused() || app.ui.focus_card.is_some() {
        app.ui.list_focus = false;
    }
    if !app.ui.list_focus || modal_open(app) || crate::ux_dialog::any_open(&ctx) {
        return;
    }
    let esc_clears = app.ui.menu.is_none() && !app.ui.list_sel.is_empty();
    let (all, up, down, esc) = ctx.input_mut(|i| {
        (
            i.consume_key(egui::Modifiers::COMMAND, egui::Key::A),
            i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowUp),
            i.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowDown),
            esc_clears && i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
        )
    });
    let open = app.client.state.selected_thread().cloned();
    if all {
        app.ui.list_sel.select_all(order);
    }
    if up {
        app.ui.list_sel.extend(order, -1, open.as_ref());
    }
    if down {
        app.ui.list_sel.extend(order, 1, open.as_ref());
    }
    if esc {
        app.ui.list_sel.clear();
    }
}


/// Every row as shown, with its section: grouped by tag a thread is listed under each of its
/// tags, and a range runs over the rows between the two clicked, not from a thread's first copy.
pub(crate) fn list_rows(app: &HirdApp, secs: &[Section]) -> (Vec<hird_core::ThreadKey>, Vec<String>) {
    secs.iter()
        .flat_map(|s| s.visible_rows().iter().chain(s.settled_rows.iter().filter(|_| settled_visible(app, s, &app.ui.search))).map(|r| (r.key.clone(), s.id.clone())))
        .unzip()
}

/// The rows as shown now: the selection's anchor and head follow their rows (section and
/// thread) to where they are in the new order, and what is no longer listed leaves it.
pub(crate) fn set_list_order(app: &mut HirdApp, order: Vec<hird_core::ThreadKey>, sections: Vec<String>) {
    let old_order = std::mem::take(&mut app.ui.list_order);
    let old_sections = std::mem::take(&mut app.ui.list_order_sections);
    if !app.ui.list_sel.is_empty() || !old_order.is_empty() {
        let now: std::collections::HashMap<(&str, &hird_core::ThreadKey), usize> = sections.iter().zip(&order)
            .enumerate().map(|(i, (s, k))| ((s.as_str(), k), i)).collect();
        app.ui.list_sel.rows_moved(|i| now.get(&(old_sections.get(i)?.as_str(), old_order.get(i)?)).copied());
    }
    app.ui.list_sel.retain_listed(&order);
    app.ui.list_order = order;
    app.ui.list_order_sections = sections;
}

/// Does what a thread-menu entry says.
pub(crate) fn run_menu_action(app: &mut HirdApp, ctx: &egui::Context, key: &hird_core::ThreadKey, action: MenuAction, actions: &mut Vec<Action>) {
    let k = key.clone();
    match action {
        MenuAction::CopyId => {
            ctx.copy_text(hird_core::thread_menu::copy_id(&app.client.state, key));
        }
        MenuAction::Rename => {
            let title = app.client.state.summary(key).map(|s| s.title.clone()).unwrap_or_default();
            app.ui.rename = Some((k, title));
        }
        MenuAction::Fork => actions.push(Action::OpenFork(k)),
        MenuAction::TakeOver => actions.push(Action::TakeOver(k)),
        MenuAction::Move => actions.push(Action::OpenMove(vec![k], None)),
        MenuAction::Settle => actions.push(Action::SetSettled(k, true)),
        MenuAction::Unsettle => actions.push(Action::SetSettled(k, false)),
        MenuAction::Pin => actions.push(Action::SetPinned(k, true)),
        MenuAction::Unpin => actions.push(Action::SetPinned(k, false)),
        MenuAction::Tags => actions.push(Action::OpenTags(vec![k])),
        MenuAction::Mute => actions.push(Action::OpenMute(k, false)),
        MenuAction::ChangeMute => actions.push(Action::OpenMute(k, true)),
        MenuAction::Unmute => actions.push(Action::SetMuted(k, false)),
        MenuAction::Dismiss => actions.push(Action::Dismiss(k, true)),
        MenuAction::ShowAgain => actions.push(Action::Dismiss(k, false)),
        MenuAction::Archive => actions.push(Action::OpenArchive(k)),
        MenuAction::Unarchive => actions.push(Action::Unarchive(k)),
        MenuAction::Delete => actions.push(Action::OpenDelete(k)),
        MenuAction::Forget => actions.push(Action::ForgetThread(k)),
        MenuAction::KeepOrphan => actions.push(Action::KeepOrphans(vec![k], true)),
        MenuAction::UndoKeepOrphan => actions.push(Action::KeepOrphans(vec![k], false)),
        MenuAction::CreatePr => actions.push(Action::OpenCreatePr(k)),
        MenuAction::FinishNotice => {}
        MenuAction::FinishNotify => app.client.set_finish_notice(&k, Some(hird_protocol::attach::FinishNotice::Notify)),
        MenuAction::FinishCall => app.client.set_finish_notice(&k, Some(hird_protocol::attach::FinishNotice::Call)),
        MenuAction::FinishOff => app.client.set_finish_notice(&k, None),
    }
}

/// The Create project dialog, prefilled from a temporary project's folder.
pub(crate) fn create_project_for(app: &HirdApp, target: &hird_protocol::TargetId, folder: &str) -> crate::app::CreateProject {
    // Suggest the repository root when a thread in this folder knows its repository.
    let repo_root = app
        .client
        .state
        .threads
        .iter()
        .filter(|(k, r)| &k.target == target && r.summary.cwd.as_str() == folder)
        .find_map(|(_, r)| r.summary.project.as_ref())
        .map(|p| p.path.as_str().trim_end_matches("/.git").to_owned())
        .filter(|root| root != folder);
    let name = hird_core::folder_picker::suggested_name(folder, hird_core::folder_picker::home(&app.client.state, target));
    let mut d = crate::app::CreateProject::new(target.clone(), folder, name, repo_root);
    // Clone into: the machine's projects folder, when it has one (cross-machine-projects).
    if let Some(Some(projects)) = app.client.state.projects_folders.get(target) {
        projects.clone_into(&mut d.parent);
    }
    d
}

#[allow(clippy::too_many_arguments, reason = "a row is drawn from all of these")]
pub(crate) fn row(ui: &mut egui::Ui, app: &mut HirdApp, s: &Section, r: usize, rect: Rect, selected: Option<&hird_core::ThreadKey>, now: i64, actions: &mut Vec<Action>) {
    thread_row(ui, app, s, &s.rows[r], rect, selected, now, actions, 0);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn thread_row(ui: &mut egui::Ui, app: &mut HirdApp, s: &Section, row: &hird_core::sidebar::ThreadRow, rect: Rect, selected: Option<&ThreadKey>, now: i64, actions: &mut Vec<Action>, depth: u32) {
    let p = app.p;
    let id = egui::Id::unique(("row", s.id.as_str(), row.key.to_string()));
    // A row can be dragged to another group (D144) while the grouping has a project or
    // worktree level; an archived one cannot move.
    let draggable = hird_core::moving::can_drag(app.ui.grouping) && !row.archived;
    let resp = ux::interact(ui, rect, id, if draggable { Sense::click_and_drag() } else { Sense::click() });
    if draggable && resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed() && !i.any_touches()) {
        crate::input_queue::begin_row_press(ui.ctx());
    }
    if draggable && resp.dragged() && resp.drag_started_by(egui::PointerButton::Primary) {
        let keys = if app.ui.list_sel.len() >= 2 && app.ui.list_sel.contains(&row.key) { app.ui.list_sel.in_order(&app.ui.list_order) } else { vec![row.key.clone()] };
        app.ui.drag = Some(crate::app::DragRows { keys, force_over: None });
        app.ui.menu = None;
    }
    let is_sel = selected == Some(&row.key) && app.client.state.selection == Selection::Thread(row.key.clone());
    let multi = app.ui.list_sel.contains(&row.key);
    app.ui.list_rows.push((row.key.clone(), rect));
    // While its menu is open the row keeps its hover colour (D108).
    let menu_open = (app.ui.menu == Some(Menu::Context(row.key.clone())) || app.ui.menu == Some(Menu::Selection(row.key.clone()))) && ux_side::holds_menu("side");
    let anchor = format!("sidebar.row.{}", row.key);
    let mut st = ux_side::state(&resp, &anchor);
    st.selected = is_sel;
    st.multi = multi;
    st.unread = row.display.unseen;
    st.open |= menu_open;
    st.hovered |= menu_open;
    // The pull request (D119) as a bare link in the meta line.
    app.ui.pr_visible.push(row.key.clone());
    let badge = hird_core::pr::badge_of(&app.client.state, &row.key);
    let view = hird_core::row_view::sidebar_row(&app.client.state, s, row);
    let hot = st.hovered || st.focused || ui.rect_contains_pointer(rect) || ui.memory(|m| m.has_focus(id.with("settle")));
    st.hovered |= ui.rect_contains_pointer(rect);
    let settle = hot.then(|| thread_menu(&app.client.state, &row.key, now).into_iter().filter_map(|entry| entry.item().map(|item| (item.action, item.enabled))).find(|(action, enabled)| *enabled && matches!(action, MenuAction::Settle | MenuAction::Unsettle))).flatten();
    let settle_hit = settle.map(|_| Rect::from_min_size(pos2(rect.right() - row::ICON_HIT, rect.top()), vec2(row::ICON_HIT, ROW)));
    let painted = ux_side::view_row_with_action(ui, &p, rect, st, &view, depth, settle_hit.map_or(0.0, |_| row::ICON_HIT));
    ux_side::record_visible(ui, anchor, painted.row);
    if let Some(location) = hird_core::sidebar::history_location(&app.client.state, &row.key, s) {
        resp.clone().on_hover_text(location);
    }
    tag_dots(ui, app, &row.key, rect, &resp);
    mark_tip(ui, &app.client.state, &row.key, &row.display, painted.lead);
    let key = row.key.clone();
    if app.startup_stale() {
        HirdApp::saved_row_input(ui, painted.row.hit, &key, &view.title);
        return;
    }
    if let (Some(b), Some(pr)) = (&badge, painted.pr) {
        crate::pr_ui::link(ui, app, &key, b, pr, painted.pr_more, "side", actions);
    }
    // `⋯` in the trailing slot (hover or focus): the row's menu, as a right-click would.
    let more = ux::interact(ui, painted.more, id.with("more"), Sense::click());
    let settled_clicked = if let Some((hit, (action, _))) = settle_hit.zip(settle) {
        let label = if action == MenuAction::Settle { "Settle" } else { "Unsettle" };
        let response = ux::interact(ui, hit, id.with("settle"), Sense::click()).on_hover_text(label);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        let anchor = format!("sidebar.row.{}.settle", row.key);
        let painted = ux_side::icon_action(ui.painter(), &p, hit, ux_side::state(&response, &anchor),
            if action == MenuAction::Settle { icon::CHECK } else { icon::RETURN });
        ux_side::record_visible(ui, anchor, painted);
        if response.clicked() { actions.push(Action::SetSettled(key.clone(), action == MenuAction::Settle)); }
        response.clicked()
    } else { false };
    if settled_clicked {
        // Explicit action does not open or select the row.
    } else if more.clicked() {
        ux_side::set_menu_anchor(ui.ctx(), painted.more);
        ux_side::set_menu_owner(Some("side"));
        let menu = if app.ui.list_sel.len() >= 2 && app.ui.list_sel.contains(&key) { Menu::Selection(key.clone()) } else { Menu::Context(key.clone()) };
        app.ui.toggle_menu(menu);
    } else if resp.clicked() {
        // Ctrl+click toggles the row in the selection, Shift+click selects the range from the
        // anchor; a plain click opens the thread and clears the selection (D138).
        let m = ui.input(|i| i.modifiers);
        let click = if m.command || m.ctrl {
            hird_core::bulk::Click::Toggle
        } else if m.shift {
            hird_core::bulk::Click::Range
        } else {
            hird_core::bulk::Click::Plain
        };
        let order = std::mem::take(&mut app.ui.list_order);
        // This very row: grouped by tag the thread may be listed in other sections too.
        let at = order.iter().zip(&app.ui.list_order_sections).position(|(k, sid)| *k == row.key && *sid == s.id);
        let open = match at {
            Some(at) => app.ui.list_sel.click_at(&order, at, click, selected),
            None => app.ui.list_sel.click(&order, &row.key, click, selected),
        };
        app.ui.list_order = order;
        app.ui.list_focus = true;
        if open {
            let needs = row.display.attention.is_some();
            actions.push(if needs { Action::OpenRequest(row.key.clone()) } else { Action::Open(row.key.clone()) });
        }
    }
    // Right-clicking a row of a selection of two or more opens the selection's menu.
    if app.ui.list_sel.len() >= 2 && app.ui.list_sel.contains(&key) {
        selection_menu(ui, app, &key, &resp, now, actions);
    } else {
        row_menu(ui, app, &key, &resp, now, "sidebar.thread", "side", actions);
    }
}

/// A thread's tags as small dots of their colours at the right end of its second line (the
/// first line's right end has its age), their names on hover.
fn tag_dots(ui: &egui::Ui, app: &HirdApp, key: &ThreadKey, rect: Rect, resp: &egui::Response) {
    const MAX: usize = 6;
    if rect.height() <= ROW + 1.0 {
        return;
    }
    let tags = app.client.state.thread_tags(key);
    if tags.is_empty() {
        return;
    }
    let y = rect.top() + ROW + (rect.height() - ROW) / 2.0;
    let mut x = rect.right() - row::ICON_HIT / 2.0;
    let left = x;
    for t in tags.iter().take(MAX) {
        let [r, g, b] = t.rgb();
        ui.painter().circle_filled(pos2(x, y), 3.5, egui::Color32::from_rgb(r, g, b));
        x -= 10.0;
    }
    let area = Rect::from_min_max(pos2(x + 5.0, y - 6.0), pos2(left + 5.0, y + 6.0));
    if ui.rect_contains_pointer(area) {
        let names: Vec<&str> = tags.iter().map(|t| t.name.as_str()).collect();
        resp.show_tooltip_text(names.join(" · "));
    }
}

pub(crate) fn settled_header(ui: &mut egui::Ui, app: &mut HirdApp, section: &Section, rect: Rect, actions: &mut Vec<Action>) {
    let anchor = format!("sidebar.group.{}.settled", section.id);
    let open = settled_open(app, section, &app.ui.search);
    let label = format!("Settled · {}", section.settled_rows.len());
    let compact = rect.width() < 100.0;
    let more_hit = Rect::from_min_size(pos2(rect.right() - row::ICON_HIT, rect.top()), vec2(row::ICON_HIT, ROW));
    let response = ui.interact(if compact { rect } else { rect.with_max_x(more_hit.left()) }, egui::Id::unique(&anchor), Sense::click()).on_hover_text(&label);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, &label));
    #[cfg(feature = "desktop")]
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_expanded(open));
    let st = ux_side::state(&response, &anchor);
    ux::row_back(ui.painter(), &app.p, rect, st);
    ux::row_front(ui.painter(), &app.p, rect, st);
    let text_rect = if compact {
        ux::glyph(ui.painter(), rect.center(), row::ICON, icon::CHECK, app.p.text2);
        rect
    } else {
        ui.painter().text(pos2(ux::anatomy(rect, false, 0).text_x, rect.center().y),
            egui::Align2::LEFT_CENTER, &label, ux::font(text::CAPTION), app.p.text2)
    };
    ux_side::record_visible(ui, &anchor, Painted { visual: rect, hit: response.rect, text: Some(text_rect) });
    if response.clicked() && app.ui.search.trim().is_empty() { toggle_settled(app, section); }
    let more_anchor = format!("{anchor}.more");
    let more = if compact { response.clone() } else { ui.interact(more_hit, egui::Id::unique(&more_anchor), Sense::click()).on_hover_text("Settled actions") };
    if !compact && (ui.rect_contains_pointer(rect) || more.has_focus()) {
        let painted = ux_side::icon_action(ui.painter(), &app.p, more_hit, ux_side::state(&more, &more_anchor), icon::MORE);
        ux_side::record_visible(ui, more_anchor, painted);
    }
    let menu = Menu::Header(anchor.clone());
    if !compact { more.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Settled actions")); }
    if (!compact && more.clicked()) || response.secondary_clicked() || (response.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10))) {
        ux_side::set_menu_anchor(ui.ctx(), more_hit);
        app.ui.toggle_menu(menu.clone());
    }
    let mut opened = app.ui.menu == Some(menu.clone());
    let entries = [Entry::Item(MenuRow::new(format!("Archive all ({})…", section.settled_rows.len())).id("settled.archive")),
        Entry::Item(MenuRow { danger: true, ..MenuRow::new(format!("Delete all ({})…", section.settled_rows.len())).id("settled.delete") })];
    if opened {
        let mut picked = None;
        ux_side::placed(ux_side::popup(egui::Popup::from_response(&response)), ux_side::menu_anchor(ui.ctx(), more_hit))
            .kind(egui::PopupKind::Menu).open_bool(&mut opened)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
            .show_surface("sidebar", |ui| {
                picked = ux_side::menu_body(ui, &app.p, egui::Id::unique((&anchor, "menu")), &entries, 200.0, more.id);
            });
        if let Some(choice) = picked {
            let keys = section.settled_rows.iter().map(|r| r.key.clone()).collect();
            actions.push(if choice == 0 { Action::OpenBulkArchive(keys) } else { Action::OpenBulkDelete(keys) });
            opened = false;
        }
    }
    if !opened && app.ui.menu == Some(menu) { app.ui.menu = None; }
}

/// The background mark's detail on hover (P439): how many processes, and the command when
/// there is one. Hover only, so the row under it still takes the click.
pub(crate) fn mark_tip(ui: &egui::Ui, state: &hird_core::state::AppState, key: &hird_core::ThreadKey, display: &hird_core::attention::ThreadDisplay, at: Rect) {
    if display.mark != hird_core::attention::Mark::Background {
        return;
    }
    if let Some(tip) = hird_core::attention::background_tip(state, key) {
        ui.interact(at, egui::Id::unique(("mark-tip", key.to_string())), Sense::hover()).on_hover_text(tip);
    }
}

/// The selection's menu (D138), opened by right-clicking one of its rows (or its `⋯`, or
/// Shift+F10): Orchestrate these agents (N)…, Archive selected (N)…, Mute selected (N)…, Unmute selected when any is muted,
/// Move selected (N)…, Clear selection.
fn selection_menu(ui: &egui::Ui, app: &mut HirdApp, key: &hird_core::ThreadKey, resp: &egui::Response, now: i64, actions: &mut Vec<Action>) {
    let shift_f10 = resp.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
    if resp.secondary_clicked() || shift_f10 {
        ux_side::set_menu_anchor(ui.ctx(), ux_side::opened_at(resp));
        ux_side::set_menu_owner(Some("side"));
        app.ui.menu = Some(Menu::Selection(key.clone()));
    }
    let mut open = app.ui.menu == Some(Menu::Selection(key.clone()));
    if !open {
        return;
    }
    let p = app.p;
    let keys = app.ui.list_sel.in_order(&app.ui.list_order);
    let n = keys.len();
    let any_muted = keys.iter().any(|k| app.client.state.is_muted(k, now));
    let mut items = Vec::new();
    items.push((MenuRow::new(format!("Orchestrate these agents ({n})…")).id("bulk.orchestrate"), Action::Orchestrate(keys.clone())));
    if can_manage_orphans(app, &keys) {
        let delete = MenuRow { danger: true, ..MenuRow::new(format!("Delete selected ({n})…")).id("bulk.delete") };
        items.push((delete, Action::OpenBulkDelete(keys.clone())));
        items.push((MenuRow::new("Keep as threads").id("bulk.keep"), Action::KeepOrphans(keys.clone(), true)));
    }
    items.push((MenuRow::new(format!("Archive selected ({n})…")).id("bulk.archive"), Action::OpenBulkArchive(keys.clone())));
    items.push((MenuRow::new(format!("Mute selected ({n})…")).id("bulk.mute"), Action::OpenBulkMute(keys.clone())));
    if any_muted {
        items.push((MenuRow::new("Unmute selected").id("bulk.unmute"), Action::UnmuteMany(keys.clone())));
    }
    items.push((MenuRow::new(format!("Tag selected ({n})…")).id("bulk.tags"), Action::OpenTags(keys.clone())));
    items.push((MenuRow::new(format!("Move selected ({n})…")).id("bulk.move"), Action::OpenMove(keys, None)));
    let mut entries: Vec<_> = items.iter().map(|(item, _)| Entry::Item(item.clone())).collect();
    entries.push(Entry::Gap);
    entries.push(Entry::Item(MenuRow::new("Clear selection").trailing("Esc").id("clearSelection")));
    entries.push(Entry::Scope("sidebar.bulk".into()));
    let mut picked = None;
    ux_side::placed(ux_side::popup(egui::Popup::from_response(resp)), ux_side::menu_anchor(ui.ctx(), resp.rect))
        .kind(egui::PopupKind::Menu)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
        .show_surface("sidebar", |ui| {
            picked = ux_side::menu_body(ui, &p, egui::Id::unique(("selection-menu", key.to_string())), &entries, 200.0, resp.id);
        });
    if let Some(index) = picked {
        if index == items.len() + 1 {
            actions.push(Action::ClearSelection);
        } else if let Some((_, action)) = items.into_iter().nth(index) {
            actions.push(action);
        }
    }
    if !open && app.ui.menu == Some(Menu::Selection(key.clone())) {
        app.ui.menu = None;
    }
}

/// The demo's story (demo only), opened from the Usage and hub popover's "Play the story": the
/// scenes, then streaming a reply and starting again.
/// Opens the story's menu from the popover's Play the story. The click that chose it is still
/// in this pass: the menu must not take it for a click elsewhere and close at once.
pub(crate) fn open_demo(ctx: &egui::Context, app: &mut HirdApp) {
    app.ui.toggle_menu(Menu::Demo);
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(demo_opened_id(), pass));
}

fn demo_opened_id() -> egui::Id {
    egui::Id::unique("demo-menu-opened")
}

pub(crate) fn demo_menu(ui: &mut egui::Ui, app: &mut HirdApp, resp: &egui::Response, actions: &mut Vec<Action>) {
    let mut open = app.ui.menu == Some(Menu::Demo);
    if !open {
        return;
    }
    let pass = ui.ctx().cumulative_pass_nr();
    let opening = ui.ctx().data(|d| d.get_temp::<u64>(demo_opened_id())) == Some(pass);
    let close = if opening { egui::PopupCloseBehavior::IgnoreClicks } else { egui::PopupCloseBehavior::CloseOnClick };
    let p = app.p;
    let mut entries = vec![Entry::Header(hird_core::sidebar::STORY_HEADING.into())];
    entries.extend(hird_core::demo::Scene::ALL.iter().enumerate().map(|(i, s)| Entry::Item(MenuRow::new(s.label()).id(format!("demo.scene.{i}")))));
    entries.push(Entry::Gap);
    entries.push(Entry::Item(MenuRow::new(hird_core::sidebar::STORY_STREAM).id("demo.stream")));
    entries.push(Entry::Item(MenuRow::new(hird_core::sidebar::STORY_RESET).id("demo.reset")));
    entries.push(Entry::Scope("sidebar.demo".into()));
    let n = hird_core::demo::Scene::ALL.len();
    ux_side::placed(ux_side::popup(egui::Popup::from_response(resp)), resp.rect)
        .kind(egui::PopupKind::Menu)
        .open_bool(&mut open)
        .close_behavior(close)
        .show_surface("sidebar", |ui| match ux_side::menu_body(ui, &p, egui::Id::unique("demo-menu"), &entries, 320.0, resp.id) {
            Some(i) if (1..=n).contains(&i) => actions.push(Action::Scene(hird_core::demo::Scene::ALL[i - 1])),
            Some(i) if i == n + 2 => actions.push(Action::StreamReply),
            Some(i) if i == n + 3 => actions.push(Action::DemoReset),
            _ => {}
        });
    if !open && app.ui.menu == Some(Menu::Demo) {
        app.ui.menu = None;
    }
}
