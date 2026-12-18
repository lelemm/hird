//! Dialogs over the shell: the fork dialog (screen 11) and the confirmation of a mode that
//! bypasses approvals (screen 30). Each dims the shell with the scrim and has one filled button.

use egui::{self, Align2};

use crate::app::{Action, Menu, HirdApp};
use crate::theme::Palette;
use crate::ux_dialog::{self, Event};

pub(crate) fn ultrafast_confirm(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let Some(draft) = &app.ui.ultrafast_confirm else { return };
    if !app.composer_speed(draft).is_some_and(|control| control.offers_ultrafast) {
        app.ui.ultrafast_confirm = None;
        return;
    }
    let p = app.p;
    for e in ux_dialog::show(ctx, &p, &hird_core::dialog_view::ultrafast_consent()) {
        match e {
            Event::Action(a) if a == "enable" => actions.push(Action::ConfirmUltrafast),
            Event::Action(_) => app.ui.ultrafast_confirm = None,
            _ => {}
        }
    }
}

/// Screens 30 and 30a on the dialog host (`hird_core::mode_confirm::dialog`): for one thread
/// the filled danger button named for the mode, opening on Cancel, Enter never confirming;
/// with workers, "Only this thread" (Enter), "Apply to all" and the list behind a disclosure.
pub(crate) fn mode_confirm(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(pending) = app.client.state.mode_confirm.clone() else {
        app.ui.mode_workers_open = false;
        return;
    };
    if !hird_core::mode_confirm::still_relevant(&app.client.state, &pending) {
        actions.push(Action::CancelMode);
        return;
    }
    // The menu the mode was chosen from closes.
    if app.ui.menu == Some(Menu::Mode) {
        app.ui.menu = None;
    }
    let v = hird_core::mode_confirm::view(&app.client.state, &pending);
    let view = hird_core::mode_confirm::dialog(&v, &pending, app.ui.mode_workers_open);
    for e in ux_dialog::show(ctx, &p, &view) {
        match e {
            Event::Disclose(_) => app.ui.mode_workers_open = !app.ui.mode_workers_open,
            Event::Action(a) => actions.push(match a.as_str() {
                "confirm" => Action::ConfirmMode,
                "all" => Action::ConfirmModeTree,
                _ => Action::CancelMode,
            }),
            _ => {}
        }
    }
}

/// Screen 11: fork this thread — on the dialog host, from `hird_core::fork::dialog`.
pub(crate) fn fork(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    use hird_core::fork::{self, DialogDraft};
    let p = app.p;
    let Some(mut d) = app.ui.fork.take() else { return };
    let Some(v) = fork::view(&app.client.state, &d.key, &d.choice) else { return };
    let keep_children = fork::can_keep_children(&app.client.state, &d.key).then_some(d.keep_children);
    let view = fork::dialog(&v, &d.choice, DialogDraft { preview_open: d.preview_open, keep_children, message: &d.message });
    let mut keep = true;
    for e in ux_dialog::show(ctx, &p, &view) {
        match e {
            Event::Choose(_, item) => {
                if let Some(c) = fork::choice_of(&v, &item) {
                    app.client.fork_preview(&d.key, &c.instance);
                    d.choice = c;
                }
            }
            Event::Toggle(_) => d.keep_children = !d.keep_children,
            Event::Disclose(_) => d.preview_open = !d.preview_open,
            Event::Edit(_, text) => d.message = text,
            Event::Action(a) if a == "fork" => {
                let now = fork::dialog(&v, &d.choice, DialogDraft { preview_open: d.preview_open, keep_children, message: &d.message });
                if ux_dialog::allowed(&now, "fork") {
                    let message = v.handoff.then(|| d.message.clone());
                    actions.push(Action::Fork(d.key.clone(), d.choice.clone(), message, d.keep_children));
                    keep = false;
                }
            }
            Event::Action(_) => keep = false,
            Event::Press(..) => {}
        }
    }
    if keep {
        app.ui.fork = Some(d);
    }
}

/// The Mute dialog (D90, screen 33) on the dialog host, as one form
/// (`hird_core::mute::MuteDialog::view`): the `Mute` selector reveals its fields; the date's
/// calendar is a popup under its icon (Esc closes it first). Mute (Enter) — unavailable with
/// its reason for a moment in the past — or Cancel (Esc). Times are the host's (D91).
pub(crate) fn mute(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let now = app.now();
    let zone = app.zone;
    let Some(mut d) = app.ui.mute.take() else { return };
    let cal_id = egui::Id::unique("mute-calendar");
    let was_open = d.calendar_open;
    // The calendar reads its keys before the dialog is drawn: claim them from the gate first.
    if ux_dialog::is_top(ctx, "mute") {
        ux_dialog::claim_keys(ctx);
    }
    if d.calendar_open {
        calendar_keys(ctx, &mut d, now, zone);
    }
    // An assistive action on the dialog outside the calendar is what a click there is: it acts
    // on its target and closes the calendar (read before the dialog consumes it).
    let acted_out = d.calendar_open && assistive_action_outside(ctx, egui::LayerId::new(egui::Order::Tooltip, cal_id));
    let mut keep = true;
    for e in ux_dialog::show(ctx, &p, &d.view(now, zone)) {
        match e {
            Event::Choose(sel, item) => d.choose(&sel, &item),
            Event::Edit(name, text) => match name.as_str() {
                "amount" => d.amount = text,
                "date" => {
                    d.date_text = text;
                    d.date_typed();
                }
                _ => d.time = text,
            },
            Event::Press(..) => d.toggle_calendar(),
            Event::Action(a) if a == "mute" => {
                // After this pass's edits: an emptied or past moment mutes nothing, and stays.
                if let hird_core::mute::MuteOutcome::Mute(until) = d.outcome_in(now, zone) {
                    actions.push(if d.many.is_empty() { Action::MuteUntil(d.key.clone(), until) } else { Action::MuteMany(d.many.clone(), until) });
                    keep = false;
                }
            }
            Event::Action(_) => keep = false,
            _ => {}
        }
    }
    if keep && d.calendar_open {
        // Above the dialog (its modal layer), under the calendar icon by the menu rule.
        let at = ux_dialog::part_rect(ctx, "mute", "field.calendar").unwrap_or(egui::Rect::NOTHING);
        let pos = crate::ux_side::place(ctx.content_rect(), at, CALENDAR);
        let rp = p.on_raised();
        let shown = egui::Area::new(cal_id).order(egui::Order::Tooltip).fixed_pos(pos).show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(CALENDAR, egui::Sense::hover());
            month_grid(ui, &rp, rect, &mut d, now, zone);
        });
        crate::anchors::surface(ctx, shown.response.layer_id, "dialog.mute.calendar", "dialog", shown.response.rect, crate::anchors::OverlayPolicy::Transient);
        let clicked_out = ctx.input(|i| i.pointer.any_click()) && ctx.pointer_interact_pos().is_some_and(|pt| !shown.response.rect.contains(pt) && !at.contains(pt));
        if clicked_out || acted_out {
            d.calendar_open = false;
        }
    }
    // While the calendar is open it holds the focus (also when it was open as the dialog
    // opened).
    if keep && d.calendar_open && ctx.memory(|m| m.focused()) != Some(calendar_focus()) {
        ux_dialog::yield_focus(ctx, "mute");
        ctx.memory_mut(|m| m.request_focus(calendar_focus()));
    }
    if keep && d.calendar_open != was_open {
        let icon = egui::Id::unique(("ux-dialog", "mute")).with("field.calendar");
        if d.calendar_open {
            ctx.memory_mut(|m| m.request_focus(calendar_focus()));
        } else {
            // Closed (Esc, a day chosen, a click outside): back to the icon that opened it.
            ctx.memory_mut(|m| m.request_focus(icon));
            ctx.data_mut(|m| m.remove::<bool>(egui::Id::unique("mute-calendar-keys")));
        }
    }
    if keep {
        app.ui.mute = Some(d);
    }
}

/// The calendar's size: a header row (32), the weekday row (24), six weeks of 32 × 32 days,
/// seven wide, inside the menu's padding.
const CALENDAR: egui::Vec2 = egui::Vec2::new(
    hird_core::design::row::ICON_HIT * 7.0 + hird_core::design::menu::PAD * 2.0,
    hird_core::design::row::ICON_HIT * 7.0 + hird_core::design::menu::HEADER + hird_core::design::menu::PAD * 2.0,
);

/// The calendar's keys while it is open (taken before the dialog's): arrows move the cursor
/// by a day or a week, PageUp / PageDown by a month, Enter chooses its day (not a past one),
/// Esc closes the calendar only.
fn calendar_keys(ctx: &egui::Context, d: &mut hird_core::mute::MuteDialog, now: i64, zone: hird_core::time::Zone) {
    use egui::Key;
    let n = egui::Modifiers::NONE;
    // egui's own focus move for this pass's Tab or arrows: the calendar has the keys.
    ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
    let (left, right, up, down, pgup, pgdn, enter, esc) = ctx.input_mut(|i| {
        // Tab stays in the calendar while it is open.
        i.consume_key(egui::Modifiers::SHIFT, Key::Tab);
        i.consume_key(n, Key::Tab);
        (
            i.consume_key(n, Key::ArrowLeft),
            i.consume_key(n, Key::ArrowRight),
            i.consume_key(n, Key::ArrowUp),
            i.consume_key(n, Key::ArrowDown),
            i.consume_key(n, Key::PageUp),
            i.consume_key(n, Key::PageDown),
            i.consume_key(n, Key::Enter),
            i.consume_key(n, Key::Escape),
        )
    });
    let step = i64::from(right) - i64::from(left) + 7 * (i64::from(down) - i64::from(up));
    if step != 0 {
        d.move_cursor(step);
        ctx.data_mut(|m| m.insert_temp(egui::Id::unique("mute-calendar-keys"), true));
    }
    if pgup || pgdn {
        d.shift_cursor_month(if pgdn { 1 } else { -1 });
        ctx.data_mut(|m| m.insert_temp(egui::Id::unique("mute-calendar-keys"), true));
    }
    // Esc in the same batch wins: nothing is chosen.
    if enter && !esc {
        d.choose_cursor(now, zone);
    }
    if esc {
        d.calendar_open = false;
    }
}

/// Whether this pass has an assistive action (a click, a value, a step — not a focus or a
/// scroll) addressed to a widget that is not on `layer`.
fn assistive_action_outside(ctx: &egui::Context, layer: egui::LayerId) -> bool {
    use egui::accesskit::Action as A;
    let targets: Vec<egui::accesskit::NodeId> = ctx.input(|i| {
        i.events
            .iter()
            .filter_map(|e| match e {
                egui::Event::AccessKitActionRequest(r) if !matches!(r.action, A::Focus | A::Blur | A::ScrollIntoView | A::ScrollToPoint | A::SetScrollOffset | A::ShowTooltip | A::HideTooltip) => Some(r.target_node),
                _ => None,
            })
            .collect()
    });
    targets.into_iter().any(|n| ux_dialog::node_layer(ctx, n) != Some(layer))
}

/// The calendar's own focus target (its grid): while it is open the keys are its.
fn calendar_focus() -> egui::Id {
    egui::Id::unique("mute-calendar-grid")
}

/// The calendar (D112) on its raised surface in `rect`: the month between the previous and
/// next arrows (icon actions), the weekday initials, six weeks of 32 × 32 days — today bold,
/// the chosen day on the selected fill, the cursor on the hover fill (with the ring once the
/// keys moved it), past days unavailable and not chosen. Anchored `dialog.mute.calendar.*`.
fn month_grid(ui: &mut egui::Ui, p: &Palette, rect: egui::Rect, d: &mut hird_core::mute::MuteDialog, now: i64, zone: hird_core::time::Zone) {
    use hird_core::design::{Interaction, icon, menu, radius, row, text};
    use hird_core::time;
    crate::ux::popup_surface(ui.painter(), p, rect);
    crate::anchors::record(ui.ctx(), "dialog.mute.calendar", crate::anchors::Anchor { visual: rect, hit: None, text: None });
    // The grid holds the focus while the calendar is open (its keys: `calendar_keys`).
    let grid = ui.interact(rect, calendar_focus(), egui::Sense::focusable_noninteractive());
    grid.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Grid, true, time::month_title(d.month.0, d.month.1)));
    let inner = rect.shrink(menu::PAD);
    let cell = row::ICON_HIT;
    let keys = ui.ctx().data(|m| m.get_temp::<bool>(egui::Id::unique("mute-calendar-keys"))).unwrap_or(false);
    // The month and its arrows.
    for (forward, code, part) in [(false, icon::BACK, "prev"), (true, icon::FORWARD, "next")] {
        let x = if forward { inner.right() - cell } else { inner.left() };
        let r = egui::Rect::from_min_size(egui::pos2(x, inner.top()), egui::Vec2::splat(cell));
        let resp = ui.interact(r, egui::Id::unique(("mute-calendar", part)), egui::Sense::click());
        let painted = crate::ux_side::icon_action(ui.painter(), p, r, crate::ux::interaction(&resp), code);
        crate::anchors::record(ui.ctx(), format!("dialog.mute.calendar.{part}"), painted);
        if resp.on_hover_text(if forward { "Next month" } else { "Previous month" }).clicked() {
            d.shift_cursor_month(if forward { 1 } else { -1 });
        }
    }
    let title = time::month_title(d.month.0, d.month.1);
    let font = crate::ux::font(hird_core::design::Type { bold: true, ..text::UI });
    ui.painter().text(egui::pos2(inner.center().x, inner.top() + cell / 2.0), Align2::CENTER_CENTER, title, font, p.text);
    // The weekday initials.
    let wy = inner.top() + cell;
    for (i, w) in ["M", "T", "W", "T", "F", "S", "S"].iter().enumerate() {
        let cx = inner.left() + cell * (i as f32 + 0.5);
        ui.painter().text(egui::pos2(cx, wy + menu::HEADER / 2.0), Align2::CENTER_CENTER, *w, crate::ux::font(text::CAPTION), p.text2);
    }
    let today = time::local(now, zone);
    let top = wy + menu::HEADER;
    for (wk, week) in d.month_cells().iter().enumerate() {
        for (col, day) in week.iter().enumerate() {
            let Some(day) = *day else { continue };
            let r = egui::Rect::from_min_size(egui::pos2(inner.left() + cell * col as f32, top + cell * wk as f32), egui::Vec2::splat(cell));
            let past = d.day_is_past(day, now, zone);
            let sense = if past { egui::Sense::hover() } else { egui::Sense::click() };
            let resp = ui.interact(r, egui::Id::unique(("mute-calendar-day", day)), sense);
            let at = (d.month.0, d.month.1, day);
            let cursor = d.cursor == at;
            let st = Interaction { hovered: !past && (resp.hovered() || cursor), selected: d.date == at, disabled: past, focused: cursor && keys && !past, ..Interaction::default() };
            let fill = if st.selected { Some(p.selected) } else if st.hovered { Some(p.hover) } else { None };
            if let Some(f) = fill {
                ui.painter().rect_filled(r, radius::CONTROL, f);
            }
            let is_today = (today.year, today.month, today.day) == at;
            let t = hird_core::design::Type { bold: is_today, ..text::UI };
            let c = if past { p.unavailable } else { p.text };
            let tr = ui.painter().text(r.center(), Align2::CENTER_CENTER, day.to_string(), crate::ux::font(t), c);
            if st.focused {
                crate::ux::focus_ring(ui.painter(), r, p.focus);
            }
            crate::anchors::record(ui.ctx(), format!("dialog.mute.calendar.day.{day}"), crate::anchors::Anchor { visual: r, hit: (!past).then_some(r), text: Some(tr) });
            if resp.clicked() && !past {
                d.cursor = at;
                d.pick_day(day);
            }
        }
    }
}

/// D110: "Delete <title>?" (screen 42) on the dialog host: "Also delete the session from
/// <harness>" (checked by default) when the harness can delete its own sessions, what happens,
/// the filled danger Delete and Cancel. It opens on Cancel; Esc cancels; Enter never deletes.
pub(crate) fn delete(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(mut d) = app.ui.delete.take() else { return };
    let mut keep = true;
    for e in ux_dialog::show(ctx, &p, &d.view()) {
        match e {
            Event::Toggle(_) => d.also_in_harness = !d.also_in_harness,
            Event::Action(a) if a == "delete" => {
                actions.push(Action::Delete(d.key.clone(), d.also_in_harness()));
                keep = false;
            }
            Event::Action(_) => keep = false,
            _ => {}
        }
    }
    if keep {
        app.ui.delete = Some(d);
    }
}

pub(crate) fn family_archive(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    if let Some(review) = app.client.family_archive_review.as_ref() {
        let dialog = review.dialog(|target| app.client.state.target_name(target).into());
        let answer = ux_dialog::show(ctx, &app.p, &dialog.presentation()).into_iter().find_map(|event| match event {
            Event::Action(action) => Some(action),
            _ => None,
        });
        match answer.as_deref() {
            Some("confirm") => actions.push(Action::ConfirmFamilyArchive),
            // P612: the harness lost the history; the ordinary Remove from HIRD confirmation.
            Some(hird_core::family_archive::FORGET_ACTION) => {
                app.client.family_archive_review = None;
                actions.extend(dialog.forget.map(Action::ForgetThread));
            }
            Some(_) => app.client.family_archive_review = None,
            None => {}
        }
    } else if let Some(report) = app.client.family_archive_report.as_ref() {
        match family_archive_answer(ctx, &app.p, &report.presentation()) {
            Some(true) => app.client.check_family_archive(report.cleanup_id.clone()),
            Some(false) => app.client.close_family_archive_report(),
            None => {}
        }
    }
}

/// D111: "Archive <title>?" — Archive (Enter) or Cancel (Esc).
pub(crate) fn archive(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(d) = app.ui.archive.take() else { return };
    let mut keep = true;
    for e in ux_dialog::show(ctx, &p, &d.view()) {
        match e {
            Event::Action(a) if a == "archive" => {
                actions.push(Action::Archive(d.key.clone()));
                keep = false;
            }
            Event::Action(_) => keep = false,
            _ => {}
        }
    }
    if keep {
        app.ui.archive = Some(d);
    }
}

/// The Tags dialog: a fuzzy filter it opens on, the tags it shows as a checklist (↑ ↓ from the
/// filter, Space ticks, Enter saves), Manage tags… (Settings → Tags) or Cancel.
pub(crate) fn tags(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(mut d) = app.ui.tags.take() else { return };
    let mut keep = true;
    for e in ux_dialog::show(ctx, &p, &d.view(&app.client.state)) {
        match e {
            Event::Toggle(id) => d.toggle(&id),
            Event::Edit(name, text) if name == hird_core::tags::FILTER => d.query = text,
            Event::Action(a) if a == "save" => {
                app.ui.tags = Some(d.clone());
                actions.push(Action::SaveTags);
                return;
            }
            Event::Action(a) if a == hird_core::tags::MANAGE_ACTION => {
                actions.push(Action::Settings(true));
                actions.push(Action::SettingsPage(hird_core::settings::Page::Tags));
                keep = false;
            }
            Event::Action(_) => keep = false,
            _ => {}
        }
    }
    if keep {
        app.ui.tags = Some(d);
    }
}

fn family_archive_answer(
    ctx: &egui::Context,
    palette: &crate::theme::Palette,
    view: &hird_core::dialog_view::DialogView,
) -> Option<bool> {
    ux_dialog::show(ctx, palette, view).into_iter().find_map(|event| match event {
        Event::Action(action) => Some(action == "confirm"),
        _ => None,
    })
}

/// "Update hirdd on <target> now?" — shown by **Update now** only while turns there would be
/// interrupted, with how many: the filled danger Update now (it opens on Cancel) or Cancel.
pub(crate) fn update_now(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(d) = app.ui.update_now.take() else { return };
    let mut keep = true;
    for e in ux_dialog::show(ctx, &p, &d.view()) {
        match e {
            Event::Action(a) if a == "update" => {
                actions.push(Action::ConfirmUpdateDaemon(d.target.clone()));
                keep = false;
            }
            Event::Action(_) => keep = false,
            _ => {}
        }
    }
    if keep {
        app.ui.update_now = Some(d);
    }
}

/// "Quit HIRD?" — Quit from the Commander or its key while the tray is not in use, so closing
/// the window is not a slip of the keyboard. The hub keeps running either way.
pub(crate) fn quit(ctx: &egui::Context, app: &mut HirdApp) {
    if !app.ui.quit_confirm {
        return;
    }
    let p = app.p;
    let mut quit = false;
    for e in ux_dialog::show(ctx, &p, &hird_core::dialog_view::quit()) {
        if let Event::Action(a) = e {
            app.ui.quit_confirm = false;
            quit = a == "quit";
        }
    }
    if quit {
        app.shell.quit(ctx);
    }
}

/// An update that did not install (D136), said once as the window starts: the installer ran
/// and this is still the older build, or it could not be started. One OK closes it.
pub(crate) fn update_notice(ctx: &egui::Context, app: &mut HirdApp) {
    let Some(message) = app.updater.notice.clone() else { return };
    let p = app.p;
    if ux_dialog::show(ctx, &p, &hird_core::dialog_view::update_failed(&message)).iter().any(|e| matches!(e, Event::Action(_))) {
        app.updater.notice = None;
    }
}

/// D138: one confirmation for a bulk Archive (screen 71) — "Archive 3 threads?", and, when
/// some of the chosen threads cannot be archived, which and why. Archive (Enter) or Cancel;
/// with nothing to archive only Close.
pub(crate) fn bulk_archive(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(d) = app.ui.bulk_archive.take() else { return };
    let mut keep = true;
    for e in ux_dialog::show(ctx, &p, &d.view()) {
        match e {
            Event::Action(a) if a == "archive" && d.can_archive() => {
                actions.push(Action::BulkArchive(d.plan.eligible.clone()));
                keep = false;
            }
            Event::Action(_) => keep = false,
            _ => {}
        }
    }
    if keep {
        app.ui.bulk_archive = Some(d);
    }
}

pub(crate) fn external_link(ctx: &egui::Context, app: &mut HirdApp) {
    let Some(request) = app.external_link_confirmation() else { return };
    let view = hird_core::dialog_view::confirm_external_link(request.url.as_str());
    for event in ux_dialog::show(ctx, &app.p, &view) {
        if let Event::Action(action) = event {
            app.browsers.answer_external_link(&mut app.client, action == "open");
        }
    }
}

/// "Open in browser…" (the side pane's `+` menu): an address on the thread's machine, opened
/// outside HIRD. Open in browser (Enter) or Cancel; a failure stays in the dialog with the
/// address as typed.
pub(crate) fn open_address(ctx: &egui::Context, app: &mut HirdApp) {
    let p = app.p;
    let Some((key, mut address, error)) = app.ui.open_address.take() else { return };
    let mut keep = Some(error.clone());
    for e in ux_dialog::show(ctx, &p, &hird_core::dialog_view::open_address(&address, error.as_deref())) {
        match e {
            Event::Edit(_, t) => {
                address = t;
                keep = Some(None);
            }
            Event::Action(a) if a == "open" => {
                if ux_dialog::allowed(&hird_core::dialog_view::open_address(&address, None), "open") {
                    match app.browsers.external_address(&mut app.client, &key, &address) {
                        Ok(()) => keep = None,
                        Err(why) => keep = Some(Some(why)),
                    }
                }
            }
            Event::Action(_) => keep = None,
            _ => {}
        }
    }
    app.preview_ui.external_address.clone_from(&address);
    if let Some(error) = keep {
        app.ui.open_address = Some((key, address, error));
    }
}

/// D144: Move (screens 78, 79) on the dialog host (`hird_core::moving::MoveDialog::view`):
/// the machine shown, never chosen; Project and Worktree selectors; the one sentence saying
/// what happens to the working directory. Move (Enter) or Cancel (Esc); with nothing movable
/// only Close.
pub(crate) fn move_dialog(ctx: &egui::Context, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(mut d) = app.ui.move_dialog.take() else { return };
    let view = d.view(&app.client.state);
    let art:std::collections::HashMap<String,crate::project_icons::MenuIcon>=app.client.state.projects.iter().filter(|p|p.target==d.target)
        .map(|project|(format!("move.project.{}",project.wire_id),crate::project_icons::menu_icon(ctx,app,project))).collect();
    ctx.data_mut(|data|data.insert_temp(egui::Id::new("move-project-icons"),art));
    let mut keep = true;
    for e in ux_dialog::show(ctx, &p, &view) {
        match e {
            Event::Choose(_, item) => d.choose(&app.client.state, &item),
            Event::Action(a) if a == "move" && d.can_move(&app.client.state) => {
                let st = &app.client.state;
                let moves = d.moves(st);
                let label = d.destination().map(|to| hird_core::moving::label(st, &d.target, &to)).unwrap_or_default();
                let notice = (!d.changes_folder(st)).then(|| hird_core::moving::notice(st, &moves.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>(), &label));
                actions.push(Action::Move(moves, notice));
                keep = false;
            }
            Event::Action(_) => keep = false,
            _ => {}
        }
    }
    if keep {
        app.ui.move_dialog = Some(d);
    }
}

#[cfg(test)]
mod tests {
    //! Keyboard only: each dialog opened, Tab through it, Esc, and Enter where it may confirm.
    use super::*;
    use egui::vec2;
    use hird_core::demo::threads;
    use hird_core::fork::ForkChoice;

    fn key(k: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    /// One pass of `dialog` alone, with these key presses; what it asked the app to do.
    fn pass(ctx: &egui::Context, app: &mut HirdApp, keys: &[(egui::Key, egui::Modifiers)], dialog: fn(&egui::Context, &mut HirdApp, &mut Vec<Action>)) -> Vec<Action> {
        let mut acts = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
            events: keys.iter().map(|(k, m)| key(*k, *m)).collect(),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            dialog(ui.ctx(), app, &mut acts);
            ux_dialog::end_pass(ui.ctx());
        })
        .textures_delta
        .clear();
        acts
    }

    fn focused(ctx: &egui::Context, dialog: &str, part: &str) -> bool {
        ctx.memory(|m| m.focused()) == Some(egui::Id::unique(("ux-dialog", dialog)).with(part))
    }

    const N: egui::Modifiers = egui::Modifiers::NONE;

    fn setup() -> (egui::Context, HirdApp) {
        let ctx = egui::Context::default();
        let app = crate::app::tests::demo_app(&ctx);
        (ctx, app)
    }

    #[test]
    fn delete_opens_on_cancel_enter_never_deletes_and_esc_cancels() {
        let (ctx, mut app) = setup();
        app.ui.delete = hird_core::thread_menu::DeleteDialog::new(&app.client.state, &threads::billing());
        assert!(app.ui.delete.as_ref().is_some_and(|d| d.harness_label.is_some()), "billing-service can delete its session");
        for _ in 0..2 {
            pass(&ctx, &mut app, &[], delete);
        }
        assert!(focused(&ctx, "delete", "action.cancel"), "it opens on Cancel");
        // Shift+Tab to Delete; Enter there does nothing.
        pass(&ctx, &mut app, &[(egui::Key::Tab, egui::Modifiers::SHIFT)], delete);
        let parts = ["field.harness", "action.delete", "action.cancel"];
        let at: Vec<_> = parts.iter().filter(|p| focused(&ctx, "delete", p)).collect();
        assert!(focused(&ctx, "delete", "action.delete"), "focus on {at:?} ({:?})", ctx.memory(|m| m.focused()));
        let acts = pass(&ctx, &mut app, &[(egui::Key::Enter, N)], delete);
        assert!(acts.is_empty() && app.ui.delete.is_some(), "Enter never deletes");
        // Back to the checkbox: Space unticks it, and what happens changes with it.
        pass(&ctx, &mut app, &[(egui::Key::Tab, egui::Modifiers::SHIFT)], delete);
        assert!(focused(&ctx, "delete", "field.harness"));
        let before = app.ui.delete.as_ref().map(hird_core::thread_menu::DeleteDialog::view);
        pass(&ctx, &mut app, &[(egui::Key::Space, N)], delete);
        let d = app.ui.delete.clone().expect("still open");
        assert!(!d.also_in_harness);
        assert_ne!(before.map(|v| v.body), Some(d.view().body), "the warning follows the checkbox");
        // Esc cancels: nothing deleted.
        let acts = pass(&ctx, &mut app, &[(egui::Key::Escape, N)], delete);
        assert!(acts.is_empty() && app.ui.delete.is_none());
    }

    #[test]
    fn delete_confirms_with_space_on_its_button() {
        let (ctx, mut app) = setup();
        app.ui.delete = hird_core::thread_menu::DeleteDialog::new(&app.client.state, &threads::billing());
        for _ in 0..2 {
            pass(&ctx, &mut app, &[], delete);
        }
        pass(&ctx, &mut app, &[(egui::Key::Tab, egui::Modifiers::SHIFT)], delete);
        let acts = pass(&ctx, &mut app, &[(egui::Key::Space, N)], delete);
        assert!(matches!(acts.as_slice(), [Action::Delete(k, true)] if *k == threads::billing()), "{acts:?}");
        assert!(app.ui.delete.is_none());
    }

    #[test]
    fn archive_confirms_with_enter() {
        let (ctx, mut app) = setup();
        app.ui.archive = hird_core::thread_menu::ArchiveDialog::new(&app.client.state, &threads::billing());
        for _ in 0..2 {
            pass(&ctx, &mut app, &[], archive);
        }
        assert!(focused(&ctx, "archive", "action.archive"), "it opens on Archive");
        let acts = pass(&ctx, &mut app, &[(egui::Key::Enter, N)], archive);
        assert!(matches!(acts.as_slice(), [Action::Archive(k)] if *k == threads::billing()), "{acts:?}");
    }

    #[test]
    fn a_native_fork_confirms_with_enter_and_a_handoff_only_with_its_button() {
        let (ctx, mut app) = setup();
        let fix = threads::fix();
        let native = hird_core::fork::default_choice(&app.client.state, &fix).expect("a destination");
        app.client.fork_preview(&fix, &native.instance);
        app.pump_demo();
        app.ui.fork = Some(crate::app::ForkDialog { key: fix.clone(), choice: native, preview_open: false, keep_children: false, message: String::new() });
        for _ in 0..2 {
            pass(&ctx, &mut app, &[], fork);
        }
        let acts = pass(&ctx, &mut app, &[(egui::Key::Enter, N)], fork);
        assert!(matches!(acts.as_slice(), [Action::Fork(_, _, None, false)]), "{acts:?}");

        // A handoff: it opens in the first message; neither Enter nor Ctrl+Enter sends it.
        pass(&ctx, &mut app, &[], fork);
        let dest = ForkChoice { instance: "claude".into(), model: None };
        app.client.fork_preview(&fix, &dest.instance);
        app.pump_demo();
        app.ui.fork = Some(crate::app::ForkDialog { key: fix, choice: dest, preview_open: true, keep_children: false, message: "Add the regression test.".into() });
        for _ in 0..3 {
            pass(&ctx, &mut app, &[], fork);
        }
        assert!(focused(&ctx, "fork", "field.message"), "a handoff opens in its first message");
        let acts = pass(&ctx, &mut app, &[(egui::Key::Enter, N), (egui::Key::Enter, egui::Modifiers::COMMAND)], fork);
        assert!(acts.is_empty() && app.ui.fork.is_some(), "{acts:?}");
        // Tab to Send and fork, Space sends it.
        let mut sent = Vec::new();
        for _ in 0..12 {
            if focused(&ctx, "fork", "action.fork") {
                sent = pass(&ctx, &mut app, &[(egui::Key::Space, N)], fork);
                break;
            }
            pass(&ctx, &mut app, &[(egui::Key::Tab, N)], fork);
        }
        // (The Enter above was a new line in the message.)
        assert!(matches!(sent.as_slice(), [Action::Fork(_, _, Some(m), _)] if m.starts_with("Add the regression test.")), "{sent:?}");
    }

    #[test]
    fn a_bypass_confirmation_opens_on_cancel_and_only_its_button_applies_it() {
        let (ctx, mut app) = setup();
        let fix = threads::fix();
        app.open(&fix, None);
        app.client.choose_mode(hird_core::mode_confirm::ModeTarget::Thread(fix), "bypass".into());
        assert!(app.client.state.mode_confirm.is_some());
        for _ in 0..2 {
            pass(&ctx, &mut app, &[], mode_confirm);
        }
        assert!(focused(&ctx, "mode", "action.cancel"));
        let acts = pass(&ctx, &mut app, &[(egui::Key::Enter, N)], mode_confirm);
        assert!(acts.iter().all(|a| matches!(a, Action::CancelMode)), "Enter on Cancel cancels, never confirms: {acts:?}");
        let mut app2 = setup().1;
        let ctx2 = egui::Context::default();
        app2.open(&threads::fix(), None);
        app2.client.choose_mode(hird_core::mode_confirm::ModeTarget::Thread(threads::fix()), "bypass".into());
        for _ in 0..2 {
            pass(&ctx2, &mut app2, &[], mode_confirm);
        }
        let acts = pass(&ctx2, &mut app2, &[(egui::Key::Escape, N)], mode_confirm);
        assert!(matches!(acts.as_slice(), [Action::CancelMode]), "{acts:?}");
        // Shift+Tab to the mode's button, Space applies it.
        let mut app3 = setup().1;
        let ctx3 = egui::Context::default();
        app3.open(&threads::fix(), None);
        app3.client.choose_mode(hird_core::mode_confirm::ModeTarget::Thread(threads::fix()), "bypass".into());
        for _ in 0..2 {
            pass(&ctx3, &mut app3, &[], mode_confirm);
        }
        pass(&ctx3, &mut app3, &[(egui::Key::Tab, egui::Modifiers::SHIFT)], mode_confirm);
        let acts = pass(&ctx3, &mut app3, &[(egui::Key::Enter, N)], mode_confirm);
        assert!(acts.is_empty(), "Enter on the mode's button does nothing: {acts:?}");
        let acts = pass(&ctx3, &mut app3, &[(egui::Key::Space, N)], mode_confirm);
        assert!(matches!(acts.as_slice(), [Action::ConfirmMode]), "{acts:?}");
    }

    #[test]
    fn mute_by_keyboard_until_unmuted_or_for_a_while() {
        let (ctx, mut app) = setup();
        let billing = threads::billing();
        app.apply(vec![Action::OpenMute(billing.clone(), false)]);
        assert!(app.ui.mute.is_some());
        for _ in 0..2 {
            pass(&ctx, &mut app, &[], mute);
        }
        assert!(focused(&ctx, "mute", "action.mute"), "with no field it opens on Mute");
        // Shift+Tab to the Mute selector; Space opens it, Down and Enter choose For a while.
        pass(&ctx, &mut app, &[(egui::Key::Tab, egui::Modifiers::SHIFT)], mute);
        assert!(focused(&ctx, "mute", "field.kind"));
        pass(&ctx, &mut app, &[(egui::Key::Space, N)], mute);
        pass(&ctx, &mut app, &[], mute);
        pass(&ctx, &mut app, &[(egui::Key::ArrowDown, N)], mute);
        pass(&ctx, &mut app, &[(egui::Key::Enter, N)], mute);
        pass(&ctx, &mut app, &[], mute);
        assert_eq!(app.ui.mute.as_ref().map(|d| d.choice), Some(hird_core::mute::MuteChoice::For));
        // Tab into the amount; Enter mutes for two hours.
        pass(&ctx, &mut app, &[(egui::Key::Tab, N)], mute);
        assert!(focused(&ctx, "mute", "field.amount"));
        let acts = pass(&ctx, &mut app, &[(egui::Key::Enter, N)], mute);
        assert!(matches!(acts.as_slice(), [Action::MuteUntil(k, Some(_))] if *k == billing), "{acts:?}");
    }


    #[test]
    fn move_confirms_with_enter_and_cancels_with_esc() {
        let (ctx, mut app) = setup();
        app.ui.move_dialog = Some(hird_core::moving::MoveDialog::new(&app.client.state, &[threads::fix()]));
        for _ in 0..2 {
            pass(&ctx, &mut app, &[], move_dialog);
        }
        let acts = pass(&ctx, &mut app, &[(egui::Key::Enter, N)], move_dialog);
        assert!(matches!(acts.as_slice(), [Action::Move(moves, _)] if moves.len() == 1), "{acts:?}");
        app.ui.move_dialog = Some(hird_core::moving::MoveDialog::new(&app.client.state, &[threads::fix()]));
        pass(&ctx, &mut app, &[], |_, _, _| {});
        for _ in 0..2 {
            pass(&ctx, &mut app, &[], move_dialog);
        }
        let acts = pass(&ctx, &mut app, &[(egui::Key::Escape, N)], move_dialog);
        assert!(acts.is_empty() && app.ui.move_dialog.is_none());
    }

    #[test]
    fn the_calendar_takes_the_keys_and_esc_closes_only_it() {
        let (ctx, mut app) = setup();
        app.apply(vec![Action::OpenMute(threads::billing(), false)]);
        let d = app.ui.mute.as_mut().expect("open");
        d.toggle_calendar();
        let start = d.date;
        for _ in 0..2 {
            pass(&ctx, &mut app, &[], mute);
        }
        // Right, then Down: a week and a day later; Enter chooses it and closes the calendar.
        pass(&ctx, &mut app, &[(egui::Key::ArrowRight, N)], mute);
        pass(&ctx, &mut app, &[(egui::Key::ArrowDown, N)], mute);
        let acts = pass(&ctx, &mut app, &[(egui::Key::Enter, N)], mute);
        let d = app.ui.mute.as_ref().expect("the dialog stays");
        assert!(acts.is_empty() && !d.calendar_open);
        assert_ne!(d.date, start);
        assert_eq!(d.date_text, hird_core::mute::date_label(d.date));
        // Esc with the calendar open closes it, not the dialog.
        app.ui.mute.as_mut().map(hird_core::mute::MuteDialog::toggle_calendar);
        pass(&ctx, &mut app, &[], mute);
        let acts = pass(&ctx, &mut app, &[(egui::Key::Escape, N)], mute);
        assert!(acts.is_empty());
        assert!(app.ui.mute.as_ref().is_some_and(|d| !d.calendar_open));
    }


    #[test]
    fn the_calendar_keeps_tab_and_enter_on_its_icon_opens_it() {
        let (ctx, mut app) = setup();
        app.apply(vec![Action::OpenMute(threads::billing(), false)]);
        if let Some(d) = app.ui.mute.as_mut() {
            d.choose("kind", hird_core::mute::KIND_UNTIL);
        }
        for _ in 0..2 {
            pass(&ctx, &mut app, &[], mute);
        }
        // date → calendar icon; Enter there opens the calendar, it does not mute.
        pass(&ctx, &mut app, &[(egui::Key::Tab, N)], mute);
        assert!(focused(&ctx, "mute", "field.calendar"));
        let acts = pass(&ctx, &mut app, &[(egui::Key::Enter, N)], mute);
        pass(&ctx, &mut app, &[], mute);
        assert!(acts.is_empty() && app.ui.mute.as_ref().is_some_and(|d| d.calendar_open), "{acts:?}");
        assert!(ctx.memory(|m| m.focused()) == Some(egui::Id::unique("mute-calendar-grid")), "the calendar has the focus");
        // Tab stays in the calendar.
        pass(&ctx, &mut app, &[(egui::Key::Tab, N)], mute);
        assert!(app.ui.mute.as_ref().is_some_and(|d| d.calendar_open));
        assert!(ctx.memory(|m| m.focused()) == Some(egui::Id::unique("mute-calendar-grid")));
        // Esc closes it; the focus is back on its icon.
        pass(&ctx, &mut app, &[(egui::Key::Escape, N)], mute);
        pass(&ctx, &mut app, &[], mute);
        assert!(app.ui.mute.as_ref().is_some_and(|d| !d.calendar_open));
        assert!(focused(&ctx, "mute", "field.calendar"));
    }


    #[test]
    fn update_now_opens_on_cancel_and_enter_never_updates() {
        let (ctx, mut app) = setup();
        app.ui.update_now = Some(hird_core::components::UpdateNowDialog { target: "devbox".into(), title: "Update hirdd on devbox now?".into(), body: "2 turns there are interrupted.".into() });
        for _ in 0..2 {
            pass(&ctx, &mut app, &[], update_now);
        }
        assert!(focused(&ctx, "update-now", "action.cancel"));
        pass(&ctx, &mut app, &[(egui::Key::Tab, egui::Modifiers::SHIFT)], update_now);
        let acts = pass(&ctx, &mut app, &[(egui::Key::Enter, N)], update_now);
        assert!(acts.is_empty() && app.ui.update_now.is_some());
        let acts = pass(&ctx, &mut app, &[(egui::Key::Space, N)], update_now);
        assert!(matches!(acts.as_slice(), [Action::ConfirmUpdateDaemon(_)]), "{acts:?}");
    }

    #[test]
    fn quit_cancels_with_esc_and_the_update_notice_closes_with_either_key() {
        let (ctx, mut app) = setup();
        app.ui.quit_confirm = true;
        for _ in 0..2 {
            pass(&ctx, &mut app, &[], |c, a, _| quit(c, a));
        }
        assert!(focused(&ctx, "quit", "action.quit"));
        pass(&ctx, &mut app, &[(egui::Key::Escape, N)], |c, a, _| quit(c, a));
        assert!(!app.ui.quit_confirm);
        for key in [egui::Key::Escape, egui::Key::Enter] {
            app.updater.notice = Some("The installer could not be started.".into());
            pass(&ctx, &mut app, &[], |_, _, _| {});
            for _ in 0..2 {
                pass(&ctx, &mut app, &[], |c, a, _| update_notice(c, a));
            }
            pass(&ctx, &mut app, &[(key, N)], |c, a, _| update_notice(c, a));
            assert!(app.updater.notice.is_none(), "{key:?} closes it");
        }
    }

    #[test]
    fn bulk_archive_confirms_with_enter() {
        let (ctx, mut app) = setup();
        app.ui.bulk_archive = Some(hird_core::bulk::BulkArchiveDialog::new(&app.client.state, &[threads::parser(), threads::notes()], app.now()));
        assert!(app.ui.bulk_archive.as_ref().is_some_and(hird_core::bulk::BulkArchiveDialog::can_archive));
        for _ in 0..2 {
            pass(&ctx, &mut app, &[], bulk_archive);
        }
        let acts = pass(&ctx, &mut app, &[(egui::Key::Enter, N)], bulk_archive);
        assert!(matches!(acts.as_slice(), [Action::BulkArchive(keys)] if !keys.is_empty()), "{acts:?}");
    }


    #[test]
    fn open_in_browser_takes_an_address_and_keeps_it_on_failure() {
        let (ctx, mut app) = setup();
        let fix = threads::fix();
        app.open(&fix, None);
        app.ui.open_address = Some((fix, String::new(), None));
        for _ in 0..2 {
            pass(&ctx, &mut app, &[], |c, a, _| open_address(c, a));
        }
        assert!(focused(&ctx, "open-address", "field.address"), "it opens in the address");
        // Nothing typed: Enter does nothing.
        pass(&ctx, &mut app, &[(egui::Key::Enter, N)], |c, a, _| open_address(c, a));
        assert!(app.ui.open_address.is_some());
        // (Typed: the field's text is the draft's.)
        if let Some(o) = app.ui.open_address.as_mut() {
            o.1 = "5173".into();
        }
        pass(&ctx, &mut app, &[], |c, a, _| open_address(c, a));
        assert_eq!(app.ui.open_address.as_ref().map(|o| o.1.as_str()), Some("5173"));
        pass(&ctx, &mut app, &[(egui::Key::Enter, N)], |c, a, _| open_address(c, a));
        // Opened, or the reason shown with the address kept.
        if let Some((_, address, error)) = &app.ui.open_address {
            assert_eq!(address, "5173");
            assert!(error.is_some(), "a dialog left open says why");
        }
        pass(&ctx, &mut app, &[(egui::Key::Escape, N)], |c, a, _| open_address(c, a));
        assert!(app.ui.open_address.is_none());
    }

}
