//! The one shell: sidebar | thread (header, transcript, composer, control row) | agents.

use egui::{self, Align2, vec2};
use hird_core::agents::PanelMode;
use hird_core::attention::AttentionMap;
use hird_core::state::Selection;

use crate::app::{Action, HirdApp};
use crate::widgets;

/// Below this width (in points) the sidebar folds to the strip and a docked agents panel
/// folds back to the pill (screen 21).
pub(crate) const NARROW: f32 = hird_core::design::shell::SIDEBAR_INLINE_FROM;

pub(crate) fn browser_keyboard_input(event: &egui::Event) -> bool {
    matches!(event, egui::Event::Key { pressed: true, .. } | egui::Event::Text(_)
        | egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_) | egui::Event::PasteImage(_)
        | egui::Event::Ime(egui::ImeEvent::Commit(_) | egui::ImeEvent::DeleteSurrounding { .. }))
}

pub(crate) fn show(ui: &mut egui::Ui, app: &mut HirdApp, full: egui::Rect, caption: &hird_core::shell_layout::CaptionLayout, map: &AttentionMap, now: i64, actions: &mut Vec<Action>) -> bool {
    app.ui.visible_requests.clear();
    let p = app.p;
    ui.painter().rect_filled(full, 0.0, p.bg);
    let body_top = (full.top() + caption.height).min(full.bottom());
    let narrow = full.width() < NARROW;
    let desktops = app.ui.sidebar_tab == hird_core::schedules::SidebarTab::Desktops;
    if desktops && app.ui.desktop.layout.full {
        let preview = crate::desktop_ui::show(ui, app, full, map, now, actions);
        finish_shell(ui, app, actions);
        return preview;
    }
    let selected = app.client.state.selected_thread().filter(|_| !desktops).cloned();
    let side_w = app.ui.sidebar.shown(narrow);
    let strip = side_w <= hird_core::strip::STRIP_WIDTH;
    let side = egui::Rect::from_min_max(full.min, egui::pos2(full.left() + side_w, full.bottom()));
    crate::anchors::region(ui.ctx(), "sidebar", side);
    let panel = selected.as_ref().and_then(|k| crate::sidebar_cache::context_panel(app, map, k));
    let pane = selected.as_ref().is_some_and(|k| app.browsers.areas.contains_key(k));
    let docked = panel.is_some() && app.ui.panel == PanelMode::Docked && !narrow;
    let right = if docked && !pane { egui::Rect::from_min_max(egui::pos2(full.right() - app.ui.agents_width.min(full.width() * 0.4), full.top()), full.max) } else { egui::Rect::NOTHING };
    let center = egui::Rect::from_min_max(egui::pos2(side.right(), full.top()), egui::pos2(if docked && !pane { right.left() } else { full.right() }, full.bottom()));
    use hird_core::design::{row, shell, space};
    use hird_core::shell_layout::{ChatSplit, chat_split};
    let regular_min = shell::COLUMN_MIN + 2.0 * space::CHAT_GUTTER;
    let mut split = center;
    let mut compact = false;
    if let Some(key) = selected.as_ref()
        && let Some(area) = app.browsers.areas.get_mut(key)
    {
        let fit = chat_split(center.width(), area.ratio, panel.is_some());
        area.fit_tabs(area.one_view || matches!(fit, ChatSplit::Tabs));
        if !area.tabs_full_screen() && let ChatSplit::Split { chat, compact_agents } = fit {
            split.max.x = center.left() + chat;
            compact = compact_agents;
        }
    }
    let full_browser = selected.as_ref().is_some_and(|k| !app.browsers.chat_visible(k));
    let one_view_pane = full_browser && selected.as_ref().and_then(|k| app.browsers.areas.get(k))
        .is_some_and(|area| area.one_view);
    let pane_divider = (pane && !full_browser && split.right() < center.right()).then_some(split.right());
    let panel = panel.filter(|_| !full_browser || one_view_pane);
    let mut text_region = split;
    let dock_room = split.width() - regular_min;
    if docked && pane && panel.is_some() && dock_room >= hird_core::prefs::AGENTS_MIN_WIDTH {
        text_region.max.x -= dock_room.min(app.ui.agents_width);
    }
    let chat_dock = (text_region.right() < split.right()).then(|| split.with_min_x(text_region.right()));
    let owns_float = panel.is_some() && chat_dock.is_none() && (!docked || pane);
    let pill_room = split.with_min_y(body_top);
    compact = owns_float && (compact || one_view_pane || hird_core::shell_layout::short_view(full.height()) || split.width() < hird_core::shell_layout::AGENTS_FLOATING_MIN
        || panel.as_ref().is_some_and(|panel| !crate::agents_ui::pill_fits(pill_room, panel, app)));
    let title_limit = full.left() + caption.title_right;
    let compact_rect = compact.then(|| {
        hird_core::shell_layout::compact_agents_right(title_limit, center.left(), split.right())
    }).flatten().map(|right| {
        let center_y = full.top() + crate::titlebar::HEIGHT / 2.0;
        egui::Rect::from_center_size(egui::pos2(right - row::ICON_HIT / 2.0, center_y), egui::Vec2::splat(row::ICON_HIT))
    });
    let compact_in_strip = (compact && compact_rect.is_none())
        .then(|| selected.as_ref().zip(panel.as_ref())).flatten();
    let had_pill = app.ui.chat_gutter;
    app.ui.chat_column = pane.then_some(split);
    app.ui.chat_dock = chat_dock;
    app.ui.chat_gutter = owns_float && !compact;
    app.ui.terminal_top = None;
    if compact && had_pill && (app.ui.panel == PanelMode::Card || app.ui.floating_agents_open) {
        app.ui.compact_agents_open = selected.clone();
        app.ui.floating_agents_open = false;
        app.ui.card_focus_dock = true;
    } else if !compact && let Some(open) = app.ui.compact_agents_open.take() {
        if Some(&open) == selected.as_ref() {
            if owns_float {
                app.ui.floating_agents_open = true;
                app.ui.card_focus_dock = true;
            } else if docked {
                ui.memory_mut(|m| m.request_focus(egui::Id::unique("agents-undock")));
            }
        }
    } else if app.ui.compact_agents_open.as_ref() != selected.as_ref() {
        app.ui.compact_agents_open = None;
    }
    if !owns_float {
        app.ui.floating_agents_open = false;
    }
    // Use raw input, since a click in blank transcript space also counts. This runs before
    // the thread widgets consume keys, and never reports hover, focus, or streamed content.
    if app.ui.sidebar_drawer.is_none() && ui.input(|i| i.focused) && !egui::Popup::is_any_open(ui.ctx()) {
        let search_focused = ui.memory(|m| m.has_focus(crate::sidebar::search_field_id()));
        let in_thread = |pos: egui::Pos2| pos.y >= body_top
            && (center.contains(pos) || right.contains(pos));
        let input = ui.input(|i| i.events.iter().rev().find_map(|event| match event {
            egui::Event::PointerButton { pos, pressed: true, .. } => Some(in_thread(*pos)),
            egui::Event::MouseWheel { .. } => Some(i.pointer.hover_pos().is_some_and(in_thread)),
            _ if browser_keyboard_input(event) => Some(!search_focused && app.ui.commander.is_none()),
            _ => None,
        }));
        if let Some(in_thread) = input {
            app.client.browser_interaction(selected.as_ref().filter(|_| in_thread));
        }
    }
    let hair = egui::Stroke::new(1.0, p.border);
    ui.painter().rect_filled(side, 0.0, p.panel);
    // The window's top row is its title bar (D104): the sidebar's and the thread's first rows
    // sit in it. Only the docked agents panel starts below it (the window buttons are above).
    let below = |r: egui::Rect| egui::Rect::from_min_max(egui::pos2(r.left(), body_top.max(r.top()).min(r.bottom())), r.max);
    if !full_browser {
        crate::anchors::region(ui.ctx(), "chat-surface", below(text_region));
    }
    app.ui.threads_overlay = false;
    // What this window shows, for the hub's unseen mark (D114): the open thread, while the
    // thread view is on screen.
    let showing: Vec<hird_core::ThreadKey> = match &app.client.state.selection {
        Selection::Thread(k) if !app.ui.settings && !full_browser => vec![k.clone()],
        _ => Vec::new(),
    };
    if !desktops { app.client.set_showing(showing); }
    let (notice, strip_agents) = if app.ui.sidebar_drawer.is_some() {
        crate::strip::mark(ui, side);
        (None, None)
    } else if strip {
        crate::strip::show(ui, app, map, now, side, body_top, narrow, !full_browser, compact_in_strip, actions)
    } else {
        // The sidebar lays out its own rows in the whole column: the bar in the title-bar row,
        // every item's content at x = 20 (row inset 8 + pad 12).
        ui.scope_builder(egui::UiBuilder::new().max_rect(side).id_salt("sidebar"), |ui| {
            ui.set_clip_rect(side);
            crate::sidebar::show(ui, app, map, now, side, actions);
        });
        (None, None)
    };
    if desktops {
        let room = below(center);
        let bottom = window_error_notice(ui.ctx(), app, room, actions).map_or(room.bottom(), |r| r.top());
        let preview = crate::desktop_ui::show(ui, app, room.with_max_y(bottom), map, now, actions);
        if !narrow { resize_edge(ui, app, side); }
        finish_shell(ui, app, actions);
        return preview;
    }
    // The strip and the pane keep their full height. A strip notice shares the chat's
    // background at its foot, with its own band clear of the composer and transcript.
    if let Some(notice) = notice.filter(|_| !full_browser) {
        text_region.max.y = text_region.bottom().min(notice.top() - space::S);
    }
    // Put persistent notices in a reserved band. When there is a split, use the pane's
    // foot so a notice does not consume the smaller transcript's remaining action rows.
    let notice_in_pane = full_browser || split.right() < center.right();
    let notice_bounds = if full_browser {
        center
    } else if notice_in_pane {
        center.with_min_x(split.right())
    } else {
        text_region
    };
    let mut notice_room = notice_bounds;
    if let Some(notice) = wsl_notification(ui.ctx(), app, notice_room, actions) {
        notice_room.max.y = notice.top() - space::S;
    }
    if let Some(notice) = window_error_notice(ui.ctx(), app, notice_room, actions) {
        notice_room.max.y = notice.top() - space::S;
    }
    if notice_room.bottom() < notice_bounds.bottom() {
        crate::anchors::region(ui.ctx(), "window-notices", notice_bounds.with_min_y(notice_room.bottom()));
    }
    let pane_bottom = if notice_in_pane {
        (notice_room.bottom() < notice_bounds.bottom()).then_some(notice_room.bottom())
    } else {
        text_region.max.y = notice_room.bottom();
        None
    };
    // In the title-trigger layout the rail is gone. Reserve the summary's own band in the
    // chat column so it remains readable with the card closed, including beside a file.
    let compact_resources = if compact || (full_browser && panel.is_none()) {
        selected.as_ref().map(|key| crate::agents_ui::telemetry_view(app,key))
    } else { None };
    let resource_band = compact_resources.as_ref().map(|view| {
        let height = if view.get("host").is_some() { 42.0 } else { 21.0 };
        let bottom = text_region.bottom().min(if full_browser { notice_room.bottom() } else { text_region.bottom() });
        let band = text_region.with_max_y(bottom).with_min_y((bottom-height).max(body_top));
        text_region.max.y = band.top();
        band
    });
    let draw_dock = |ui: &mut egui::Ui, app: &mut HirdApp, panel: &hird_core::agents::AgentsPanel, rect: egui::Rect, content: egui::Rect, actions: &mut Vec<Action>| {
        ui.painter().rect_filled(rect, 0.0, p.panel);
        crate::anchors::record(ui.ctx(), "agents.dock", crate::ux_side::passive(crate::ux::Painted { visual: rect, hit: rect, text: None }));
        // The dock lays out its own rows: content at its left edge + 20, like the sidebar.
        let hovered = ui.scope_builder(egui::UiBuilder::new().max_rect(content).id_salt("agents-docked"), |ui| {
            ui.set_clip_rect(rect);
            crate::agents_ui::docked(ui, app, panel, actions)
        }).inner;
        let inside = ui.rect_contains_pointer(content) && ui.input(|i| i.focused);
        crate::agents_ui::dock_hover(app, ui.ctx(), inside, hovered);
    };
    if docked && !pane && let Some(panel) = &panel {
        draw_dock(ui, app, panel, right, below(right), actions);
    }
    if let Some(edge) = pane_divider {
        let pane_header = full.with_min_x(edge).with_max_y(full.top() + crate::titlebar::HEIGHT);
        ui.painter().rect_filled(pane_header, 0.0, p.panel);
    }
    let header = selected.as_ref().and_then(|key| hird_core::header::header(&app.client.state, map, key));
    let margin = if app.ui.chat_gutter { shell::PILL_GUTTER.max(space::CHAT_GUTTER) } else { space::CHAT_GUTTER };
    let column = crate::thread::column_with(below(text_region), app.ui.chat_width, app.ui.chat_alignment, margin);
    let title_limit = compact_rect.map_or(title_limit, |r| r.left() - space::S)
        .min(if let Some(dock) = chat_dock {
            dock.left() - space::S
        } else if docked && !pane {
            right.left() - space::S
        } else if let Some(edge) = pane_divider {
            edge - space::S
        } else {
            full.right()
        });
    if let Some(header) = &header && title_limit > column.left().max(center.left()) {
        let caption = egui::Rect::from_min_max(
            egui::pos2(column.left().max(center.left()), center.top()),
            egui::pos2(title_limit, full.top() + crate::titlebar::HEIGHT),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(caption).id_salt("thread-title"), |ui| {
            ui.set_clip_rect(caption);
            crate::thread::title_row(ui, &p, header, column, actions);
        });
    }
    let compact_button = compact_rect.zip(panel.as_ref()).zip(selected.as_ref()).map(|((rect, panel), key)| {
        crate::agents_ui::compact_button(ui, app, key, panel, rect)
    }).or(strip_agents);
    let preview_target = |app: &HirdApp| selected.as_ref().and_then(|key| app.ui.dock_preview.target(key)).cloned();
    let drawn_target = preview_target(app);
    let content = if selected.is_some() {
        if full_browser && resource_band.is_some() { below(center).with_max_y(text_region.bottom()) } else { below(center) }
    } else {
        center.with_max_y(text_region.bottom())
    };
    crate::anchors::region(ui.ctx(), "chat", below(text_region));
    let previewing = ui.scope_builder(egui::UiBuilder::new().max_rect(content).id_salt("center"), |ui| {
        ui.set_clip_rect(content);
        match app.client.state.selection.clone() {
            Selection::Thread(key) => return crate::thread::show(ui, app, map, &key, header.as_ref(), column, pane_bottom, now, actions),
            Selection::NewThread(id) => {
                if let Some(key) = crate::commander::selected_terminal_key(app)
                    && crate::thread::terminal_panel(ui, app, &key)
                {
                    return false;
                }
                crate::composer::draft_view(ui, app, id, title_limit, caption.height, actions);
            }
            Selection::None if crate::commander::selected_terminal_key(app).is_some_and(|key| app.browsers.terms.panel_open(&key)) => {
                if let Some(key) = crate::commander::selected_terminal_key(app) {
                    crate::thread::terminal_panel(ui, app, &key);
                }
            }
            _ if hird_core::first_run::is_first_run(&app.client.state) => crate::first_run::show(ui, app, actions),
            // The hub in this PC's WSL could not be brought to this build (P423): say why, Retry.
            #[cfg(feature = "hub")]
            _ if app.wsl_update_failed() => {
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() / 2.0 - 60.0).max(0.0));
                    ui.set_max_width(520.0);
                    crate::settings::wsl_update_offer(ui, app, actions);
                });
            }
            // The hub moved away from this PC and does not answer: offer to start it here again.
            #[cfg(feature = "hub")]
            _ if app.reclaim_offered() => {
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() / 2.0 - 60.0).max(0.0));
                    ui.set_max_width(520.0);
                    crate::settings::reclaim_offer(ui, app, actions);
                });
            }
            _ => {
                ui.centered_and_justified(|ui| {
                    ui.label(widgets::secondary(empty_workspace(app), &p));
                });
            }
        }
        false
    }).inner;
    if let Some((band,view)) = resource_band.zip(compact_resources.as_ref()) {
        ui.painter().rect_filled(band,0.0,p.panel);
        ui.scope_builder(egui::UiBuilder::new().max_rect(band.shrink2(vec2(space::S,0.0))).id_salt("compact-resources"),|ui| {
            ui.set_clip_rect(band);
            ui.spacing_mut().item_spacing.y = 0.0;
            crate::agents_ui::resource_summary(ui,&p,view);
        });
    }
    // With a side pane, the docked panel goes where the thread view left room for it.
    let dock = app.ui.chat_dock.filter(|_| docked && pane);
    if let (Some(panel), Some(dock)) = (&panel, dock) {
        draw_dock(ui, app, panel, dock.with_min_y(full.top()), dock, actions);
    }
    let browser = selected.as_ref().and_then(|k| app.browsers.areas.get(k));
    let chat = match app.ui.chat_column {
        Some(column) if browser.is_some() => column,
        _ => below(center),
    };
    if !full_browser && (browser.is_none() || app.ui.drop_preview
        || ui.input(|i| i.pointer.hover_pos().is_some_and(|p| chat.contains(p)))) {
        drop_target(ui, app, chat, actions);
    }
    // Paint one continuous boundary after the panel surfaces. Resize hits stay beneath
    // the caption, where they cannot intercept the window's drag or caption buttons.
    let divider = |edge: f32, name: &str| {
        let x = ui.painter().round_to_pixel_center(edge);
        ui.painter().vline(x, full.y_range(), hair);
        let rect = egui::Rect::from_min_size(egui::pos2(x - hair.width / 2.0, full.top()), vec2(hair.width, full.height()));
        crate::anchors::record(ui.ctx(), format!("shell.divider.{name}"), crate::anchors::Anchor { visual: rect, hit: None, text: None });
    };
    divider(side.right(), "sidebar");
    if let Some(edge) = pane_divider {
        divider(edge, "pane");
    }
    if docked && !pane {
        divider(right.left(), "agents");
    }
    if let Some(dock) = dock {
        divider(dock.left(), "agents");
    }
    if docked && !pane {
        agents_edge(ui, app, below(right));
    } else if let Some(dock) = dock {
        agents_edge(ui, app, dock);
    }
    if !narrow {
        resize_edge(ui, app, side);
    }
    let floating_column = if let Some(panel) = &panel
        && !(docked && !pane)
        && dock.is_none()
    {
        // Inside the chat column when a side pane is open (never over the pane).
        let column = if pane && !one_view_pane { app.ui.chat_column } else { Some(below(center)) };
        // Above the terminal panel under the composer, never over it.
        let column = column.map(|mut c| {
            c.min.y = c.top().max(body_top);
            c.max.y = c.max.y.min(text_region.bottom());
            if let Some(top) = app.ui.terminal_top.filter(|t| *t > c.top()) {
                c.max.y = c.max.y.min(top);
            }
            c
        });
        if let Some(column) = column {
            if let Some(trigger) = &compact_button {
                crate::agents_ui::floating_compact(ui.ctx(), app, column, panel, trigger, actions);
            } else if !compact {
                crate::agents_ui::floating(ui.ctx(), app, column, panel, actions);
            }
        }
        column
    } else {
        None
    };
    if !(docked && !pane) && dock.is_none() && floating_column.is_none() {
        crate::agents_ui::dock_hover(app, ui.ctx(), false, None);
    }
    // Card and in-chat dock layout can resolve hover after drawing the transcript.
    if preview_target(app) != drawn_target {
        ui.ctx().request_repaint();
    }

    finish_shell(ui, app, actions);
    previewing
}

// The thread beside a desktop owns the same dialogs and request visibility as a main thread.
fn finish_shell(ui: &mut egui::Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
    rename_dialog(ui.ctx(), app, actions);
    create_project_dialog(ui.ctx(), app, actions);
    crate::folder_picker::show(ui.ctx(), app, crate::folder_picker::PickerFor::CreateProject);
    crate::folder_picker::show(ui.ctx(), app, crate::folder_picker::PickerFor::PermissionFolder);
    new_worktree_dialog(ui.ctx(), app, actions);
    crate::dialogs::fork(ui.ctx(), app, actions);
    crate::dialogs::delete(ui.ctx(), app, actions);
    crate::dialogs::archive(ui.ctx(), app, actions);
    crate::dialogs::tags(ui.ctx(), app, actions);
    crate::dialogs::bulk_archive(ui.ctx(), app, actions);
    crate::dialogs::move_dialog(ui.ctx(), app, actions);
    crate::dialog_ui::inbox_modal(ui.ctx(), app, actions);
    crate::updates_ui::show(ui.ctx(), app, actions);
    if app.ui.settings || !ui.input(|i| i.focused) || ui.input(|i| i.viewport().minimized == Some(true)) {
        app.ui.visible_requests.clear();
    }
    app.client.set_visible_requests(std::mem::take(&mut app.ui.visible_requests));
}

pub(crate) fn window_error_notice(ctx: &egui::Context, app: &mut HirdApp, room: egui::Rect, actions: &mut Vec<Action>) -> Option<egui::Rect> {
    use hird_core::design::{depth, space};
    let error = app.client.window_notice()?;
    let mesa_notice = error.text == crate::display::MESA_FALLBACK_NOTICE;
    let width = depth::DIALOG_FORM.min((room.width() - space::M * 2.0 - space::S * 2.0).max(space::XL));
    let shown = egui::Area::new(egui::Id::unique("window-error")).order(egui::Order::Foreground)
        .pivot(Align2::CENTER_BOTTOM).fixed_pos(egui::pos2(room.center().x, room.bottom() - space::S)).show(ctx, |ui| {
            let visible = ui.is_visible();
            let rect = crate::ux_side::surface_frame(&app.p, space::M).show(ui, |ui| {
                ui.set_max_width(width);
                error_notice(ui, app, error, actions);
            }).response.rect;
            (rect, visible)
        });
    let (rect, visible) = shown.inner;
    let id = format!("window.notice.{}", error.id);
    crate::anchors::record(ctx, &id, crate::anchors::Anchor { visual: rect, hit: None, text: None });
    crate::anchors::surface(ctx, shown.response.layer_id, id, "window", rect, crate::anchors::OverlayPolicy::Clear);
    if mesa_notice && visible && !ctx.will_discard() {
        app.display.acknowledge_mesa_notice();
    }
    Some(rect)
}

pub(crate) fn error_notice(ui: &mut egui::Ui, app: &HirdApp, error: &hird_core::client::ClientError, actions: &mut Vec<Action>) {
    let p = if error.key.is_some() { app.p } else { app.p.on_raised() };
    ui.push_id(error.id, |ui| {
        use hird_core::design::{icon, row, space, text};
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = space::S;
            use hird_core::client::NoticeTone;
            match error.tone {
                NoticeTone::Error => crate::ux::status_glyph(ui, icon::ERROR, p.failed, row::ONE),
                NoticeTone::Warning => crate::ux::status_glyph(ui, icon::WARNING, p.needs, row::ONE),
                NoticeTone::Info => {}
            }
            ui.label(egui::RichText::new(&error.text).font(crate::ux::font(text::UI)).color(p.text2));
            let dismiss = crate::ux::icon_action(ui, &p, icon::CLOSE, hird_core::shell_layout::DISMISS_NOTICE, true);
            let scope = if error.key.is_some() { "thread" } else { "window" };
            crate::ux_side::record_visible(ui, format!("{scope}.notice.{}.dismiss", error.id), crate::ux::Painted::same(dismiss.rect));
            if dismiss.clicked() {
                actions.push(Action::DismissError(error.id, error.key.clone()));
            }
        });
    });
}

pub(crate) fn empty_workspace(app: &HirdApp) -> String {
    let hub = &app.client.state.hub;
    if hub.attached {
        format!("Choose a thread, or start one with {}.", crate::commander::tip(app, "New", hird_core::commands::Cmd::NewThread))
    } else {
        hub.last_error.clone().unwrap_or_else(|| "Attaching to the hub…".to_owned())
    }
}


/// Create project (screen 29) on the dialog host (`CreateProject::view`): the machine shown,
/// where the project comes from when the target can clone, the folder (Browse… opens the folder
/// picker over it, P606), the repository root, the name — or the repository's URL, where to
/// clone it (Browse… too) and its folder; Create project / Clone (Enter) or Cancel. A clone
/// keeps the dialog open until it is done ([`HirdApp::settle_clone_dialog`]).
fn create_project_dialog(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(target) = app.ui.create_project.as_ref().map(|cp| cp.target.clone()) else { return };
    // The home folder resolves `~` and names a project in it.
    crate::folder_picker::ensure_home(app, &target);
    let Some(mut cp) = app.ui.create_project.take() else { return };
    let home = hird_core::folder_picker::home(&app.client.state, &cp.target).map(str::to_owned);
    cp.folder_changed(home.as_deref());
    let moving = if cp.cloning { 0 } else { project_thread_count(app, &cp.target, &cp.folder) };
    let view = cp.view(&app.client.state, moving);
    let mut keep = true;
    let mut browse = false;
    for e in crate::ux_dialog::show(ctx, &p, &view) {
        use crate::ux_dialog::Event;
        match e {
            Event::Edit(name, text) => cp.edit(&name, text, home.as_deref()),
            Event::Press(name, _) if name == "browse" => browse = true,
            Event::Press(..) => {
                if let Some(root) = cp.repo_root.clone() {
                    cp.folder = root;
                    cp.folder_changed(home.as_deref());
                }
            }
            Event::Choose(selector, item) => cp.choose(&selector, &item),
            Event::Action(a) if a == "create" || a == "clone" => {
                if let Some(action) = cp.submit(&app.client.state, moving) {
                    // A clone keeps the dialog: it shows how the clone goes, and closes when done.
                    keep = matches!(action, Action::CloneProject);
                    actions.push(action);
                }
            }
            Event::Action(_) => keep = false,
            _ => {}
        }
    }
    if keep {
        let start = cp.browse_start();
        app.ui.create_project = Some(cp);
        if browse {
            crate::folder_picker::open(app, &target, &start, crate::folder_picker::PickerFor::CreateProject);
        }
    }
}

pub(crate) fn project_thread_count(app: &HirdApp, target: &hird_protocol::TargetId, folder: &str) -> usize {
    use hird_core::folder_picker::{Resolution, home, resolve};
    let folder = match resolve(folder, home(&app.client.state, target), None) {
        Resolution::Full(path) => path,
        _ => folder.trim().to_owned(),
    };
    app.client.state.threads.iter().filter(|(key, record)| {
        &key.target == target && hird_core::projects::contains(&folder, record.summary.cwd.as_str())
            && app.client.state.project_of(key).is_none()
    }).count()
}

/// New worktree (P609), from the new-thread sentence's worktree menu: the name, the branch it is
/// based on (P613: a filter field over the branches, ↑ ↓ and Enter choose), Create worktree
/// (Enter) or Cancel; the target's refusal stays in the dialog, in words.
fn new_worktree_dialog(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(dialog) = app.client.state.new_worktree.clone() else { return };
    let root = dialog.root(&app.client.state);
    let mut close = false;
    for e in crate::ux_dialog::show(ctx, &p, &dialog.view(root.as_deref())) {
        match e {
            crate::ux_dialog::Event::Edit(name, text) => {
                if let Some(d) = app.client.state.new_worktree.as_mut() {
                    if name == hird_core::worktrees::BASE { d.edit_base(&text) } else { d.edit_name(&text) }
                }
            }
            crate::ux_dialog::Event::Choose(_, item) => {
                if let Some(d) = app.client.state.new_worktree.as_mut() {
                    d.choose(&item);
                }
            }
            crate::ux_dialog::Event::Action(a) if a == "create" => {
                // Enter in a narrowed branch filter chooses its best match first.
                if app.client.state.new_worktree.as_mut().is_some_and(hird_core::worktrees::NewWorktree::submit) {
                    actions.push(Action::CreateWorktree);
                }
            }
            crate::ux_dialog::Event::Action(_) => close = true,
            _ => {}
        }
    }
    if close {
        app.client.state.new_worktree = None;
    }
}

/// Rename (from a row's context menu): `thread/rename`, under `threadRename`.
fn rename_dialog(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some((key, mut title)) = app.ui.rename.take() else { return };
    let mut keep = true;
    for e in crate::ux_dialog::show(ctx, &p, &hird_core::dialog_view::rename(&title)) {
        match e {
            crate::ux_dialog::Event::Edit(_, t) => title = t,
            crate::ux_dialog::Event::Action(a) if a == "rename" => {
                // After this pass's edits: an emptied title renames nothing.
                if crate::ux_dialog::allowed(&hird_core::dialog_view::rename(&title), "rename") {
                    actions.push(Action::Rename(key.clone(), title.clone()));
                    keep = false;
                }
            }
            crate::ux_dialog::Event::Action(_) => keep = false,
            _ => {}
        }
    }
    if keep {
        app.ui.rename = Some((key, title));
    }
}

fn wsl_notification(ctx: &egui::Context, app: &mut HirdApp, room: egui::Rect, actions: &mut Vec<Action>) -> Option<egui::Rect> {
    use crate::ux::{self, ButtonText};
    use hird_core::design::{depth, icon, menu, radius, row, sheet::ButtonVariant::Quiet, space, text};

    let composer_target = app.client.state.selected_thread()
        .filter(|key| app.browsers.chat_visible(key)).map(|key| &key.target);
    let notices: Vec<_> = app.client.floating_stopped_wsl_notices(composer_target).collect();
    if notices.is_empty() { return None; }
    let p = app.p.on_raised();
    // In short views, give the notice more room horizontally so a wrapped line and
    // its padding don't consume the transcript's remaining keyboard viewport.
    let short = hird_core::shell_layout::short_view(room.height());
    let width_limit = if short { depth::DIALOG_FORM } else { menu::WIDTH };
    let width = (room.width() - space::M * 2.0 - space::S * 2.0).min(width_limit).max(space::XL);
    let vertical_padding = if short { space::XS } else { space::M };
    let shown = egui::Area::new(egui::Id::unique("wsl-notices")).order(egui::Order::Foreground)
        .pivot(Align2::RIGHT_BOTTOM).fixed_pos(room.right_bottom() - vec2(space::S, space::S))
        .show(ctx, |ui| {
            egui::Frame::NONE.fill(p.raised).corner_radius(radius::CARD).shadow(ux::shadow(&p, depth::MENU))
                .inner_margin(egui::Margin::symmetric(space::M as i8, vertical_padding as i8)).show(ui, |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = space::S;
                let mut draw = |ui: &mut egui::Ui| {
                    for (id, notice) in &notices {
                        ui.push_id(id, |ui| {
                            let group = ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = space::S;
                                ux::status_glyph(ui, icon::WARNING, p.needs, row::SLOT);
                                let spec = ButtonText { variant: Quiet, label: hird_core::header::START_STOPPED_TARGET, hint: None };
                                let action_width = crate::ux_side::quiet_size(ui, spec.label).x;
                                ui.scope(|ui| {
                                    ui.set_width((ui.available_width() - action_width - space::S).max(space::XL));
                                    crate::cards::role_label(ui, notice, text::UI, p.text);
                                });
                                let start = ux::button(ui, &p, &spec, true);
                                crate::ux_side::record_visible(ui, format!("wsl.notice.{id}.start"), ux::Painted::same(start.rect));
                                if start.clicked() {
                                    actions.push(Action::StartTarget(id.clone()));
                                }
                            });
                            crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("wsl.notice.{id}"),
                                crate::anchors::Anchor { visual: group.response.rect, hit: None, text: None });
                        });
                    }
                };
                if notices.len() > 1 {
                    egui::ScrollArea::vertical().max_height(row::ONE * 3.0 + space::S * 2.0).auto_shrink([false, true]).show(ui, draw);
                } else {
                    draw(ui);
                }
            }).response.rect
        });
    crate::anchors::record(ctx, "wsl.notices", crate::anchors::Anchor { visual: shown.inner, hit: None, text: None });
    crate::anchors::surface(ctx, shown.response.layer_id, "wsl.notices", "window", shown.inner, crate::anchors::OverlayPolicy::Clear);
    Some(shown.inner)
}

/// Files dragged over the window attach to the open composer (docs/06-attachments.md): while
/// they hover, the thread view shows a quiet "Drop to attach"; dropped anywhere — transcript or
/// composer — they become chips. Nothing happens where there is no composer to take them.
fn drop_target(ui: &mut egui::Ui, app: &mut HirdApp, area: egui::Rect, actions: &mut Vec<Action>) {
    let Some(d) = app.open_composer() else { return };
    let (hovering, dropped) = ui.input(|i| {
        let paths: Vec<String> = i.raw.dropped_files.iter().map(|f| f.path()).filter(|p| p.is_absolute()).map(|p| p.to_string_lossy().into_owned()).collect();
        (!i.raw.hovered_files.is_empty(), paths)
    });
    if !dropped.is_empty() {
        actions.push(Action::AttachPaths(d, dropped));
    }
    if !(hovering || app.ui.drop_preview) {
        return;
    }
    use hird_core::design::{icon, radius, row, space, text};

    let p = app.p;
    let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop-target")));
    // Keep the persistent region separator visible.
    let area = area.with_min_x(area.left() + space::HAIR);
    painter.rect_filled(area, 0.0, p.scrim);
    let inner = area.shrink(space::XL);
    let label = hird_core::attachments::DROP_TO_ATTACH;
    painter.rect_filled(inner, radius::CARD, p.faint);
    let g = crate::ux_side::galley(ui, label, crate::ux::font(text::SECTION), p.text);
    let total = row::SLOT + space::S + g.size().x;
    let left = inner.center().x - total / 2.0;
    crate::ux::glyph(&painter, egui::pos2(left + row::SLOT / 2.0, inner.center().y), row::ICON, icon::ATTACH, p.text2);
    let top = inner.center().y - text::SECTION.line / 2.0;
    let ink = crate::ux_side::put(&painter, g, left + row::SLOT + space::S, top, text::SECTION.line, p.text);
    crate::anchors::surface(ui.ctx(), painter.layer_id(), "composer.attach.drop", "composer", area, crate::anchors::OverlayPolicy::PaintOnly);
    crate::anchors::record_visible(ui.ctx(), area, "composer.attach.drop", crate::anchors::Anchor { visual: inner, hit: None, text: Some(ink) });
}

/// The hairline beside the docked agents panel resizes it (D105), between its minimum and
/// maximum width; the width is remembered.
fn agents_edge(ui: &mut egui::Ui, app: &mut HirdApp, right: egui::Rect) {
    let edge = egui::Rect::from_min_max(egui::pos2(right.left() - 3.0, right.top()), egui::pos2(right.left() + 3.0, right.bottom()));
    let resp = ui.interact(edge, egui::Id::unique("agents-edge"), egui::Sense::drag()).on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    crate::ux_side::record_visible(ui, "agents.dock.resize", crate::ux::Painted::same(edge));
    if resp.drag_started() {
        app.ui.agents_drag = Some(right.width());
    }
    if resp.dragged()
        && let (Some(start), Some(origin), Some(now)) = (app.ui.agents_drag, ui.input(|i| i.pointer.press_origin()), ui.input(|i| i.pointer.interact_pos()))
    {
        app.ui.agents_width = hird_core::prefs::agents_width(start - (now.x - origin.x));
    }
    if resp.drag_stopped() {
        app.ui.agents_drag = None;
    }
    if resp.hovered() || resp.dragged() {
        ui.painter().vline(right.left(), right.y_range(), egui::Stroke::new(2.0, app.p.focus));
    }
}

/// The hairline beside the sidebar is its resize handle: drag it between the minimum and the
/// maximum width; well below the minimum the sidebar collapses to the strip, and dragging out
/// of the strip brings it back (hird_core::strip).
fn resize_edge(ui: &mut egui::Ui, app: &mut HirdApp, side: egui::Rect) {
    let edge = egui::Rect::from_min_max(egui::pos2(side.right() - 3.0, side.top()), egui::pos2(side.right() + 3.0, side.bottom()));
    let resp = ui.interact(edge, egui::Id::unique("sidebar-edge"), egui::Sense::drag()).on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    if resp.drag_started() {
        app.ui.sidebar_drag = Some(side.width());
    }
    if resp.dragged()
        && let (Some(start), Some(origin), Some(now)) = (app.ui.sidebar_drag, ui.input(|i| i.pointer.press_origin()), ui.input(|i| i.pointer.interact_pos()))
    {
        app.ui.sidebar.drag_to(start + now.x - origin.x);
    }
    if resp.drag_stopped() {
        app.ui.sidebar_drag = None;
    }
    if resp.hovered() || resp.dragged() {
        ui.painter().vline(side.right(), side.y_range(), egui::Stroke::new(2.0, app.p.focus));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One window pass over Create project and the folder picker, with the keyboard gate.
    fn pass(ctx: &egui::Context, app: &mut HirdApp, keys: &[(egui::Key, egui::Modifiers)]) -> Vec<Action> {
        let mut acts = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
            events: keys.iter().map(|(k, m)| egui::Event::Key { key: *k, physical_key: None, pressed: true, repeat: false, modifiers: *m }).collect(),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            crate::ux_dialog::hold_keys(ui.ctx(), &app.requested_dialogs());
            create_project_dialog(ui.ctx(), app, &mut acts);
            crate::folder_picker::show(ui.ctx(), app, crate::folder_picker::PickerFor::CreateProject);
            crate::ux_dialog::end_pass(ui.ctx());
        })
        .textures_delta
        .clear();
        acts
    }

    /// Passes with the demo target answering in between, until the picker's folder has listed.
    fn settle(ctx: &egui::Context, app: &mut HirdApp) {
        for _ in 0..6 {
            app.pump_demo();
            pass(ctx, app, &[]);
        }
    }

    fn focused(ctx: &egui::Context, dialog: &str, part: &str) -> bool {
        ctx.memory(|m| m.focused()) == Some(egui::Id::unique(("ux-dialog", dialog)).with(part))
    }

    fn at(ctx: &egui::Context, part: &str) -> bool {
        focused(ctx, "create-project", part)
    }

    fn in_picker(ctx: &egui::Context, part: &str) -> bool {
        focused(ctx, hird_core::folder_picker::DIALOG_ID, part)
    }

    fn picker_view(app: &HirdApp) -> hird_core::folder_picker::PickerView {
        app.ui.folder_picker.as_ref().expect("the picker is open").picker.view(&app.client.state)
    }

    const N: egui::Modifiers = egui::Modifiers::NONE;

    /// Create project by keyboard (P606): it opens in the folder; Tab to Browse…, Space opens
    /// the folder picker over it at that folder, its filter focused (P614); in the list Down and
    /// Enter go up a folder (the Folder field behind stays as it was); Enter in the path field
    /// uses the folder shown; the name follows; Enter in the name creates.
    #[test]
    fn create_project_by_keyboard() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.create_project = Some(crate::sidebar::create_project_for(&app, &"devbox".into(), "~/scratch/spike-7"));
        settle(&ctx, &mut app);
        assert!(at(&ctx, "field.folder"), "it opens in the folder");
        assert_eq!(app.ui.create_project.as_ref().unwrap().name, "spike-7");
        pass(&ctx, &mut app, &[(egui::Key::Tab, N)]);
        assert!(at(&ctx, "field.browse"));
        pass(&ctx, &mut app, &[(egui::Key::Space, N)]);
        assert!(app.ui.folder_picker.is_some(), "Browse… opens the picker");
        settle(&ctx, &mut app);
        assert!(in_picker(&ctx, "field.filter"), "the picker opens in its filter (P614)");
        let v = picker_view(&app);
        assert_eq!(v.folder.as_deref(), Some("/home/dev/scratch/spike-7"), "`~/…` opens in the home folder");
        assert_eq!(v.field, "/home/dev/scratch/spike-7");
        for _ in 0..4 {
            if in_picker(&ctx, "field.folders") { break; }
            pass(&ctx, &mut app, &[(egui::Key::Tab, N)]);
        }
        assert!(in_picker(&ctx, "field.folders"));
        pass(&ctx, &mut app, &[(egui::Key::ArrowDown, N)]);
        let acts = pass(&ctx, &mut app, &[(egui::Key::Enter, N)]);
        assert!(acts.is_empty(), "Enter in the list neither creates nor chooses: {acts:?}");
        settle(&ctx, &mut app);
        assert_eq!(picker_view(&app).folder.as_deref(), Some("/home/dev/scratch"), "Parent folder");
        assert_eq!(app.ui.create_project.as_ref().unwrap().folder, "~/scratch/spike-7", "browsing does not write the Folder field");
        for _ in 0..4 {
            if in_picker(&ctx, "field.path") { break; }
            pass(&ctx, &mut app, &[(egui::Key::Tab, egui::Modifiers::SHIFT)]);
        }
        assert!(in_picker(&ctx, "field.path"));
        pass(&ctx, &mut app, &[(egui::Key::Enter, N)]);
        assert!(app.ui.folder_picker.is_none(), "Use this folder closes the picker");
        let cp = app.ui.create_project.as_ref().unwrap();
        assert_eq!(cp.folder, "/home/dev/scratch");
        assert_eq!(cp.name, "scratch", "the suggested name follows the folder");
        pass(&ctx, &mut app, &[]);
        for _ in 0..6 {
            if at(&ctx, "field.name") { break; }
            pass(&ctx, &mut app, &[(egui::Key::Tab, N)]);
        }
        assert!(at(&ctx, "field.name"));
        let acts = pass(&ctx, &mut app, &[(egui::Key::Enter, N)]);
        assert!(matches!(acts.as_slice(), [Action::CreateProject(cp)] if cp.folder == "/home/dev/scratch"), "{acts:?}");
    }

    /// Clone a repository: offered only when the target can clone; "From" switches the dialog;
    /// the folder and the name follow the URL; Enter clones and the dialog stays until the
    /// project is there, then closes.
    #[test]
    fn create_project_by_cloning_a_repository() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let target = hird_protocol::TargetId::new("devbox");
        app.ui.create_project = Some(crate::sidebar::create_project_for(&app, &target, "/home/dev/api"));
        let source = |app: &HirdApp| {
            let cp = app.ui.create_project.as_ref().unwrap();
            serde_json::to_string(&cp.view(&app.client.state, 0)).unwrap().contains("Clone a repository")
        };
        assert!(!source(&app), "not offered by a hirdd that cannot clone");
        app.client.state.targets.iter_mut().find(|t| t.entry.id == target).unwrap().entry.state.daemon = Some(hird_protocol::attach::DaemonSummary {
            build: "test".into(), older: false, can_update: false, schema_hash_matches: true, port_forward: false, file_view: false, file_bytes: false,
            terminal: false, budget_time_limit: false, project_clone: true, projects_folder: false, worktrees: false, target_browser: false, target_browser_suggest: false, worktree_base: false, schedules: false, schedule_forge_events: false, dashboards: false, remote_desktop: false, tailnet_enroll: false, terminal_unavailable_reason: None,
        });
        assert!(source(&app));

        let cp = app.ui.create_project.as_mut().unwrap();
        cp.choose(hird_core::projects::SOURCE, hird_core::projects::SOURCE_CLONE);
        assert_eq!(cp.parent, "/home/dev", "it clones beside the folder");
        let revision = cp.field_revision;
        cp.edit("url", "https://github.com/acme/widgets.git".into(), None);
        assert_eq!((cp.folder_name.as_str(), cp.clone_name.as_str()), ("widgets", "widgets"));
        assert!(cp.field_revision > revision, "a renderer keeping field drafts shows the derived folder and name");
        cp.edit("name", "Widgets".into(), None);
        cp.edit("url", "https://github.com/acme/gadgets".into(), None);
        assert_eq!((cp.folder_name.as_str(), cp.clone_name.as_str()), ("gadgets", "Widgets"), "a name the user typed stays");
        for _ in 0..2 {
            pass(&ctx, &mut app, &[]);
        }
        assert!(at(&ctx, "field.url"), "it opens in the URL");
        let acts = pass(&ctx, &mut app, &[(egui::Key::Enter, N)]);
        assert!(matches!(acts.as_slice(), [Action::CloneProject]), "{acts:?}");
        assert!(app.ui.create_project.is_some(), "the dialog stays while it clones");
        app.apply(acts);
        let op = app.ui.create_project.as_ref().and_then(|c| c.clone_op.clone()).expect("sent");
        assert_eq!(app.client.state.project_clones.get(&op), Some(&hird_core::state::CloneStatus::Running));
        assert!(pass(&ctx, &mut app, &[(egui::Key::Enter, N)]).is_empty(), "not sent twice while it runs");
        app.pump_demo();
        assert!(app.settle_clone_dialog());
        assert!(app.ui.create_project.is_none(), "closed once the project is there");
        assert!(app.client.state.projects.iter().any(|p| p.folder == "/home/dev/gadgets" && p.name == "Widgets"));
        assert!(app.client.state.project_clones.is_empty());
    }

    /// After an unknown outcome the same operation is asked again only with the same details;
    /// changed details are a new clone with a new operation id.
    #[test]
    fn an_unknown_clone_is_checked_with_its_own_details_only() {
        use hird_core::state::CloneStatus;
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let target = hird_protocol::TargetId::new("devbox");
        let mut cp = crate::sidebar::create_project_for(&app, &target, "/home/dev/api");
        cp.cloning = true;
        cp.edit("url", "https://github.com/acme/widgets.git".into(), None);
        let first = hird_protocol::OpId::new("op-first");
        cp.clone_op = Some(first.clone());
        cp.clone_sent = Some(cp.clone_details());
        app.ui.create_project = Some(cp);
        app.client.state.project_clones.insert(first.clone(), CloneStatus::Failed { message: "lost".into(), unknown: true, shown: false });
        let cp = app.ui.create_project.as_ref().unwrap();
        assert_eq!(cp.clone_to_check(&app.client.state), Some(first.clone()), "the same details: ask the same operation");
        assert!(matches!(cp.clone_progress(&app.client.state), hird_core::projects::CloneProgress::Failed { unknown: true, .. }));
        app.ui.create_project.as_mut().unwrap().edit("url", "https://github.com/acme/gadgets.git".into(), None);
        let cp = app.ui.create_project.as_ref().unwrap();
        assert_eq!(cp.clone_to_check(&app.client.state), None, "changed details are a new clone");
        assert!(matches!(cp.clone_progress(&app.client.state), hird_core::projects::CloneProgress::Failed { unknown: false, .. }), "the button says Clone again");
        app.apply(vec![Action::CloneProject]);
        let cp = app.ui.create_project.as_ref().unwrap();
        assert_ne!(cp.clone_op.as_ref(), Some(&first));
        assert_eq!(cp.clone_sent.as_ref().map(|d| d[0].as_str()), Some("https://github.com/acme/gadgets.git"));
    }

    /// Esc in the picker goes back to Create project unchanged (Create project stays open);
    /// the repository root still fills the folder; a relative folder is a field error that
    /// blocks Create.
    #[test]
    fn escape_from_the_picker_keeps_create_project_and_relative_folders_are_refused() {
        use egui::Key;
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let target = hird_protocol::TargetId::new("devbox");
        let mut project = crate::sidebar::create_project_for(&app, &target, "/home/dev/scratch/");
        project.repo_root = Some("/home/dev/hird/".into());
        project.name = "Typed by me".into();
        app.ui.create_project = Some(project);
        settle(&ctx, &mut app);
        pass(&ctx, &mut app, &[(Key::Tab, N)]);
        assert!(at(&ctx, "field.browse"));
        pass(&ctx, &mut app, &[(Key::Space, N)]);
        settle(&ctx, &mut app);
        assert_eq!(picker_view(&app).folder.as_deref(), Some("/home/dev/scratch"));
        // Into a subfolder, then Esc.
        for _ in 0..4 {
            if in_picker(&ctx, "field.folders") { break; }
            pass(&ctx, &mut app, &[(Key::Tab, N)]);
        }
        pass(&ctx, &mut app, &[(Key::ArrowDown, N)]);
        pass(&ctx, &mut app, &[(Key::ArrowDown, N)]);
        pass(&ctx, &mut app, &[(Key::Enter, N)]);
        settle(&ctx, &mut app);
        assert_eq!(picker_view(&app).folder.as_deref(), Some("/home/dev/scratch/spike-7"));
        pass(&ctx, &mut app, &[(Key::Escape, N)]);
        assert!(app.ui.folder_picker.is_none());
        let cp = app.ui.create_project.as_ref().expect("Create project stays open");
        assert_eq!(cp.folder, "/home/dev/scratch/");
        assert_eq!(cp.name, "Typed by me");
        pass(&ctx, &mut app, &[]);

        for _ in 0..8 {
            if at(&ctx, "field.root") { break; }
            pass(&ctx, &mut app, &[(Key::Tab, N)]);
        }
        assert!(at(&ctx, "field.root"));
        pass(&ctx, &mut app, &[(Key::Space, N)]);
        let cp = app.ui.create_project.as_ref().unwrap();
        assert_eq!(cp.folder, "/home/dev/hird/");
        assert_eq!(cp.name, "Typed by me", "a typed name is never replaced");

        app.ui.create_project.as_mut().unwrap().folder = "projects/x".into();
        let cp = app.ui.create_project.as_ref().unwrap();
        let view = hird_core::projects::create_dialog("devbox", &cp.folder, &cp.name, None, 0);
        assert!(!crate::ux_dialog::allowed(&view, "create"));
        for _ in 0..8 {
            if at(&ctx, "field.name") { break; }
            pass(&ctx, &mut app, &[(Key::Tab, N)]);
        }
        let acts = pass(&ctx, &mut app, &[(Key::Enter, N)]);
        assert!(acts.is_empty(), "a relative folder does not create: {acts:?}");
    }

    #[test]
    fn rename_by_keyboard() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = hird_core::demo::threads::parser();
        app.ui.rename = Some((key.clone(), "Try the new parser".into()));
        let mut run = |app: &mut HirdApp, k: Option<egui::Key>| {
            let mut acts = Vec::new();
            let events = k.map(|k| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: N }).into_iter().collect();
            ctx.run_ui(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))), events, ..Default::default() }, |ui| {
                rename_dialog(ui.ctx(), app, &mut acts);
                crate::ux_dialog::end_pass(ui.ctx());
            })
            .textures_delta
            .clear();
            acts
        };
        run(&mut app, None);
        run(&mut app, None);
        let acts = run(&mut app, Some(egui::Key::Enter));
        assert!(matches!(acts.as_slice(), [Action::Rename(k, t)] if *k == key && t == "Try the new parser"), "{acts:?}");
        app.ui.rename = Some((key, "x".into()));
        run(&mut app, None);
        run(&mut app, None);
        let acts = run(&mut app, Some(egui::Key::Escape));
        assert!(acts.is_empty() && app.ui.rename.is_none());
    }


    /// Review 2, round 2: an action sees the field after every edit of its input batch.
    #[test]
    fn an_action_sees_the_edits_of_its_own_batch() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = hird_core::demo::threads::parser();
        let k = |key: egui::Key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: N };
        let mut run = |app: &mut HirdApp, events: Vec<egui::Event>| {
            let mut acts = Vec::new();
            ctx.run_ui(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))), events, ..Default::default() }, |ui| {
                rename_dialog(ui.ctx(), app, &mut acts);
                crate::ux_dialog::end_pass(ui.ctx());
            })
            .textures_delta
            .clear();
            acts
        };
        // "x", End, Backspace, Enter in one batch: the title is empty, nothing is renamed, the
        // dialog stays.
        app.ui.rename = Some((key.clone(), "x".into()));
        run(&mut app, vec![]);
        run(&mut app, vec![]);
        let acts = run(&mut app, vec![k(egui::Key::End), k(egui::Key::Backspace), k(egui::Key::Enter)]);
        assert!(acts.is_empty(), "{acts:?}");
        assert_eq!(app.ui.rename.as_ref().map(|r| r.1.as_str()), Some(""), "open, with the edit");
        // "ab", End, Backspace, Enter: renamed to "a", once.
        app.ui.rename = Some((key.clone(), "ab".into()));
        run(&mut app, vec![]);
        let acts = run(&mut app, vec![k(egui::Key::End), k(egui::Key::Backspace), k(egui::Key::Enter)]);
        assert!(matches!(acts.as_slice(), [Action::Rename(_, t)] if t == "a"), "{acts:?}");
    }

}
