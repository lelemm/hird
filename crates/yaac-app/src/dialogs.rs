//! Dialogs over the shell: the fork dialog (screen 11) and the confirmation of a mode that
//! bypasses approvals (screen 30). Each dims the shell with the scrim and has one filled button.

use egui::{self, Align2, Margin, RichText, vec2};

use crate::app::{Action, Menu, YaacApp};
use crate::icons;
use crate::theme::{self, Palette, size};
use crate::widgets;
use crate::ux_dialog::{self, Event};

/// The scrim behind a dialog: dims the shell and swallows clicks.
pub(crate) fn scrim(ctx: &egui::Context, p: &Palette, id: &str) {
    egui::Area::new(egui::Id::unique(("scrim", id))).order(egui::Order::Middle).fixed_pos(egui::pos2(0.0, 0.0)).interactable(true).show(ctx, |ui| {
        let r = ctx.content_rect();
        ui.painter().rect_filled(r, 0.0, p.scrim);
        ui.allocate_rect(r, egui::Sense::click());
    });
}

fn window(title: &str, p: &Palette, ctx: &egui::Context) -> egui::Window<'static> {
    egui::Window::new(title.to_owned())
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .frame(egui::Frame::popup(&ctx.global_style()).fill(p.raised).inner_margin(Margin::same(20)))
}

pub(crate) fn ultrafast_confirm(ctx: &egui::Context, app: &mut YaacApp, actions: &mut Vec<Action>) {
    use yaac_core::controls::{ULTRAFAST_CONFIRM_BODY, ULTRAFAST_CONFIRM_TITLE};
    let Some(draft) = &app.ui.ultrafast_confirm else { return };
    if !app.composer_speed(draft).is_some_and(|control| control.offers_ultrafast) {
        app.ui.ultrafast_confirm = None;
        return;
    }
    let p = app.p;
    scrim(ctx, &p, "ultrafast");
    window("ultrafast-confirm", &p, ctx).show(ctx, |ui| {
        ui.set_width(420.0);
        ui.label(RichText::new(ULTRAFAST_CONFIRM_TITLE).font(theme::bold(size::SECTION + 1.5)));
        ui.add_space(8.0);
        ui.label(ULTRAFAST_CONFIRM_BODY);
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            let cancel = widgets::plain(ui, &p, "Cancel", Some("Esc"));
            if cancel.clicked() {
                app.ui.ultrafast_confirm = None;
            }
            let confirm = danger(ui, &p, "Enable Ultrafast");
            if confirm.clicked() {
                actions.push(Action::ConfirmUltrafast);
            }
            if !confirm.has_focus() && !cancel.has_focus() {
                cancel.request_focus();
            }
        });
    });
}

/// Screen 30: "Let this agent act without asking?" Cancel is the focused default (Esc
/// cancels); Enter does not confirm; the confirming action is the one filled button, in the
/// failed colour.
pub(crate) fn mode_confirm(ctx: &egui::Context, app: &mut YaacApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(pending) = app.client.state.mode_confirm.clone() else { return };
    if !yaac_core::mode_confirm::still_relevant(&app.client.state, &pending) {
        actions.push(Action::CancelMode);
        return;
    }
    let v = yaac_core::mode_confirm::view(&app.client.state, &pending);
    scrim(ctx, &p, "mode");
    // Esc cancels; Enter is swallowed so it can never confirm.
    let esc = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if pending.workers.is_empty() { ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)); }
    if esc {
        actions.push(Action::CancelMode);
        return;
    }
    window("mode-confirm", &p, ctx).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.horizontal(|ui| {
            widgets::icon(ui, 20.0, |pa, c, d| icons::warning(pa, c, d, p.needs, p.raised));
            ui.label(RichText::new(&v.title).font(theme::bold(size::SECTION + 1.5)));
        });
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.label(&v.body.0);
            ui.label(RichText::new(&v.mode_name).font(theme::bold(size::UI)));
            ui.label(&v.body.1);
        });
        ui.add_space(8.0);
        for l in &v.lines {
            ui.label(widgets::secondary(l, &p));
        }
        ui.add_space(8.0);
        if !pending.workers.is_empty() {
            ui.collapsing("Show workers", |ui| {
                egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                    for worker in &pending.workers { ui.label(&worker.label); }
                });
            });
        }
        ui.label(widgets::secondary(&v.footer, &p));
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            let cancel = widgets::plain(ui, &p, "Cancel", Some("Esc"));
            if cancel.clicked() {
                actions.push(Action::CancelMode);
            }
            ui.add_space(8.0);
            let confirm = danger(ui, &p, &v.confirm_label);
            if confirm.clicked() {
                actions.push(Action::ConfirmMode);
            }
            if !pending.workers.is_empty() {
                let all = widgets::plain(ui, &p, "Apply to all", None);
                if all.clicked() { actions.push(Action::ConfirmModeTree); }
                if !cancel.has_focus() && !all.has_focus() && !confirm.has_focus() { confirm.request_focus(); }
                return;
            }
            // Cancel is the default: it holds the focus unless the user tabbed to the other.
            if !confirm.has_focus() {
                if !cancel.has_focus() {
                    cancel.request_focus();
                }
                widgets::focus_ring(ui, cancel.rect, &p);
            }
        });
    });
}

/// The filled button in the failed colour.
pub(crate) fn danger(ui: &mut egui::Ui, p: &Palette, label: &str) -> egui::Response {
    let font = theme::bold(size::UI);
    let g = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), font, p.on_primary));
    let (rect, resp) = ui.allocate_exact_size(vec2(g.size().x + 24.0, 28.0), egui::Sense::click());
    let fill = if resp.hovered() { p.failed.gamma_multiply(0.9) } else { p.failed };
    ui.painter().rect_filled(rect, 5.0, fill);
    ui.painter().galley(egui::pos2(rect.left() + 12.0, rect.center().y - g.size().y / 2.0), g, p.on_primary);
    if resp.has_focus() {
        widgets::focus_ring(ui, rect, p);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Screen 11: fork this thread — on the dialog host, from `yaac_core::fork::dialog`.
pub(crate) fn fork(ctx: &egui::Context, app: &mut YaacApp, actions: &mut Vec<Action>) {
    use yaac_core::fork::{self, DialogDraft};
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
                let message = v.handoff.then(|| d.message.clone());
                actions.push(Action::Fork(d.key.clone(), d.choice.clone(), message, d.keep_children));
                keep = false;
            }
            Event::Action(_) => keep = false,
            Event::Icon(..) => {}
        }
    }
    if keep {
        app.ui.fork = Some(d);
    }
}

/// The Mute dialog (D90): until I unmute it (default), for a duration, or until a date and
/// time — all in the host's local time. One filled button, Mute (Enter); Cancel (Esc). A
/// moment in the past cannot be chosen: Mute is unavailable with the reason beside it.
pub(crate) fn mute(ctx: &egui::Context, app: &mut YaacApp, actions: &mut Vec<Action>) {
    use yaac_core::mute::{DurationUnit, MuteChoice, MuteOutcome};
    let p = app.p;
    let now = app.now();
    let zone = app.zone;
    let Some(mut d) = app.ui.mute.take() else { return };
    scrim(ctx, &p, "mute");
    let esc = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if esc {
        return;
    }
    let outcome = d.outcome_in(now, zone);
    let enter = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    let mut done = false;
    window("mute", &p, ctx).show(ctx, |ui| {
        ui.set_width(420.0);
        ui.label(RichText::new(&d.title).font(theme::bold(size::SECTION + 1.5)));
        ui.add_space(12.0);
        ui.spacing_mut().item_spacing.y = 8.0;
        let radio = |ui: &mut egui::Ui, d: &mut yaac_core::mute::MuteDialog, c: MuteChoice, label: &str| {
            let r = ui.radio(d.choice == c, label);
            if r.clicked() {
                d.choice = c;
            }
        };
        radio(ui, &mut d, MuteChoice::Forever, "Until I unmute it");
        ui.horizontal(|ui| {
            radio(ui, &mut d, MuteChoice::For, "For");
            let r = widgets::field(ui, &p, &mut d.amount, "2", 44.0, false);
            if r.gained_focus() || r.changed() {
                d.choice = MuteChoice::For;
            }
            // A selector (a word and a chevron), not a boxed combo.
            let sel = widgets::selector(ui, &p, d.unit.label(), true);
            crate::widgets::menu_popup(egui::Popup::menu(&sel), &p).show(|ui| {
                for u in DurationUnit::ALL {
                    if ui.selectable_label(u == d.unit, u.label()).clicked() {
                        d.unit = u;
                        d.choice = MuteChoice::For;
                    }
                }
            });
        });
        if let Some(prev) = d.for_preview(now, zone) {
            ui.horizontal(|ui| {
                ui.add_space(26.0);
                ui.label(widgets::secondary(prev, &p));
            });
        }
        ui.horizontal(|ui| {
            radio(ui, &mut d, MuteChoice::Until, "Until");
            // The date is a field with a calendar button (D112); the calendar is a dropdown,
            // never part of the dialog's own layout.
            let r = widgets::field(ui, &p, &mut d.date_text, "2026-11-21", 92.0, true);
            if r.changed() {
                d.date_typed();
            } else if r.gained_focus() {
                d.choice = MuteChoice::Until;
            }
            let cal = widgets::icon_button(ui, &p, 16.0, "Choose a date", icons::calendar);
            if cal.clicked() {
                d.calendar_open = !d.calendar_open;
                d.choice = MuteChoice::Until;
                d.month = (d.date.0, d.date.1);
            }
            ui.add_space(6.0);
            let r = widgets::field(ui, &p, &mut d.time, "14:30", 64.0, true);
            if r.gained_focus() || r.changed() {
                d.choice = MuteChoice::Until;
            }
            if d.calendar_open {
                let mut open = true;
                widgets::menu_popup(egui::Popup::from_response(&cal), &p)
                    .kind(egui::PopupKind::Popup)
                    .id(egui::Id::unique("mute-calendar"))
                    .open_bool(&mut open)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| month_grid(ui, &p, &mut d, now, zone));
                if !open {
                    d.calendar_open = false;
                }
            }
        });
        ui.add_space(4.0);
        ui.label(widgets::secondary("The agent keeps working. If it gets blocked it still comes to the top of its group.", &p));
        ui.add_space(10.0);
        ui.horizontal(|ui| match &outcome {
            MuteOutcome::Mute(until) => {
                if widgets::primary(ui, &p, "Mute", Some("Enter")).clicked() || enter {
                    actions.push(if d.many.is_empty() { Action::MuteUntil(d.key.clone(), *until) } else { Action::MuteMany(d.many.clone(), *until) });
                    done = true;
                }
                if widgets::plain(ui, &p, "Cancel", Some("Esc")).clicked() {
                    done = true;
                }
            }
            MuteOutcome::Unavailable(why) => {
                widgets::unavailable(ui, &p, "Mute", why);
                if widgets::plain(ui, &p, "Cancel", Some("Esc")).clicked() {
                    done = true;
                }
            }
        });
    });
    if !done {
        app.ui.mute = Some(d);
    }
}

/// The calendar dropdown in the calm style: the month and two arrows, weekday initials, six
/// rows of days; past days unavailable, the chosen day on the selected-row tint.
fn month_grid(ui: &mut egui::Ui, p: &Palette, d: &mut yaac_core::mute::MuteDialog, now: i64, zone: yaac_core::time::Zone) {
    use yaac_core::time;
    let cell = vec2(30.0, 24.0);
    let cell_size = cell;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
        ui.horizontal(|ui| {
            let arrow = |ui: &mut egui::Ui, forward: bool| {
                let (r, resp) = ui.allocate_exact_size(cell, egui::Sense::click());
                if resp.hovered() || resp.has_focus() {
                    ui.painter().rect_filled(r.shrink(1.0), 5.0, p.faint);
                }
                icons::nav(ui.painter(), r.center(), 14.0, forward, p.text);
                resp
            };
            let back = arrow(ui, false);
            ui.add_sized(vec2(cell.x * 5.0, cell.y), egui::Label::new(RichText::new(time::month_title(d.month.0, d.month.1)).font(theme::bold(size::UI))));
            let fwd = arrow(ui, true);
            if back.clicked() {
                d.shift_month(-1);
            }
            if fwd.clicked() {
                d.shift_month(1);
            }
        });
        ui.horizontal(|ui| {
            for w in ["M", "T", "W", "T", "F", "S", "S"] {
                ui.add_sized(cell, egui::Label::new(widgets::secondary(w, p)));
            }
        });
        // Always six week rows: the dropdown never changes size between months (D112).
        for week in d.month_cells() {
            ui.horizontal(|ui| {
                for cell in week {
                    let (r, resp) = ui.allocate_exact_size(cell_size, egui::Sense::click());
                    let Some(day) = cell else { continue };
                    let past = d.day_is_past(day, now, zone);
                    let chosen = d.date == (d.month.0, d.month.1, day);
                    if chosen {
                        ui.painter().rect_filled(r.shrink(1.0), 5.0, p.selected);
                    } else if resp.hovered() && !past {
                        ui.painter().rect_filled(r.shrink(1.0), 5.0, p.faint);
                    }
                    let c = if past { p.unavailable } else { p.text };
                    ui.painter().text(r.center(), Align2::CENTER_CENTER, day.to_string(), theme::ui(size::SMALL + 0.5), c);
                    if resp.clicked() && !past {
                        d.pick_day(day);
                    }
                }
            });
        }
    });
}

/// D110: "Delete <title>?" (screen 42) on the dialog host: "Also delete the session from
/// <harness>" (checked by default) when the harness can delete its own sessions, what happens,
/// the filled danger Delete and Cancel. It opens on Cancel; Esc cancels; Enter never deletes.
pub(crate) fn delete(ctx: &egui::Context, app: &mut YaacApp, actions: &mut Vec<Action>) {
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

/// D111: "Archive <title>?" (screen 43) — Archive (Enter) or Cancel (Esc).
pub(crate) fn archive(ctx: &egui::Context, app: &mut YaacApp, actions: &mut Vec<Action>) {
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

/// "Update yaacd on <target> now?" — shown by **Update now** only while turns there would be
/// interrupted, with how many. Update now (Enter) or Cancel (Esc).
pub(crate) fn update_now(ctx: &egui::Context, app: &mut YaacApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(d) = app.ui.update_now.take() else { return };
    scrim(ctx, &p, "update-now");
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        return;
    }
    let enter = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    let mut keep = true;
    window("update-now", &p, ctx).show(ctx, |ui| {
        ui.set_width(420.0);
        ui.label(RichText::new(&d.title).font(theme::bold(size::SECTION + 1.5)));
        ui.add_space(10.0);
        ui.label(widgets::secondary(d.body.clone(), &p));
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if danger(ui, &p, "Update now").clicked() || enter {
                actions.push(Action::ConfirmUpdateDaemon(d.target.clone()));
                keep = false;
            }
            if widgets::plain(ui, &p, "Cancel", Some("Esc")).clicked() {
                keep = false;
            }
        });
    });
    if keep {
        app.ui.update_now = Some(d);
    }
}

/// "Quit YAAC?" — Quit from the Commander or its key while the tray is not in use, so closing
/// the window is not a slip of the keyboard. The hub keeps running either way.
pub(crate) fn quit(ctx: &egui::Context, app: &mut YaacApp) {
    if !app.ui.quit_confirm {
        return;
    }
    let p = app.p;
    scrim(ctx, &p, "quit");
    let esc = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let enter = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    if esc {
        app.ui.quit_confirm = false;
        return;
    }
    let mut quit = enter;
    window("quit-confirm", &p, ctx).show(ctx, |ui| {
        ui.set_width(400.0);
        ui.label(RichText::new("Quit YAAC?").font(theme::bold(size::SECTION + 1.5)));
        ui.add_space(8.0);
        ui.label("The window closes. The hub keeps running, and so do the agents' turns; open YAAC again to see them.");
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if widgets::plain(ui, &p, "Cancel", Some("Esc")).clicked() {
                app.ui.quit_confirm = false;
            }
            ui.add_space(8.0);
            if widgets::primary(ui, &p, "Quit", Some("Enter")).clicked() {
                quit = true;
            }
        });
    });
    if quit {
        app.ui.quit_confirm = false;
        app.shell.quit(ctx);
    }
}

/// An update that did not install (D136), said once as the window starts: the installer ran
/// and this is still the older build, or it could not be started. One button closes it.
pub(crate) fn update_notice(ctx: &egui::Context, app: &mut YaacApp) {
    let Some(message) = app.updater.notice.clone() else { return };
    let p = app.p;
    scrim(ctx, &p, "update-notice");
    let close = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape) || i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    let mut ok = close;
    window("update-notice", &p, ctx).show(ctx, |ui| {
        ui.set_width(420.0);
        ui.label(RichText::new("The update was not installed").font(theme::bold(size::SECTION + 1.5)));
        ui.add_space(8.0);
        ui.label(&message);
        ui.add_space(14.0);
        if widgets::primary(ui, &p, "OK", Some("Enter")).clicked() {
            ok = true;
        }
    });
    if ok {
        app.updater.notice = None;
    }
}

/// D138: one confirmation for a bulk Archive — "Archive 3 threads?", and, when some of the
/// chosen threads cannot be archived, which and why ("3 of 5 can be archived; 2 are
/// running"). Archive (Enter) or Cancel (Esc); with nothing to archive only Close.
pub(crate) fn bulk_archive(ctx: &egui::Context, app: &mut YaacApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(d) = app.ui.bulk_archive.take() else { return };
    scrim(ctx, &p, "bulk-archive");
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        return;
    }
    let enter = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    let mut keep = true;
    window("bulk-archive", &p, ctx).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.label(RichText::new(&d.title).font(theme::bold(size::SECTION + 1.5)));
        ui.add_space(10.0);
        if d.can_archive() {
            ui.label(widgets::secondary(d.body, &p));
        }
        if let Some(why) = &d.skipped {
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                crate::widgets::icon(ui, 14.0, |pa, c, dd| crate::icons::info(pa, c, dd, p.text2));
                ui.add(egui::Label::new(RichText::new(format!("{why}.")).font(theme::ui(size::SMALL)).color(p.text)).wrap());
            });
        }
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if d.can_archive() {
                if widgets::primary(ui, &p, "Archive", Some("Enter")).clicked() || enter {
                    actions.push(Action::BulkArchive(d.plan.eligible.clone()));
                    keep = false;
                }
                if widgets::plain(ui, &p, "Cancel", Some("Esc")).clicked() {
                    keep = false;
                }
            } else if widgets::primary(ui, &p, "Close", Some("Esc")).clicked() || enter {
                keep = false;
            }
        });
    });
    if keep {
        app.ui.bulk_archive = Some(d);
    }
}

/// A field-shaped dropdown: the value on a faint fill, a chevron at the right end. Disabled,
/// it is drawn in secondary text with no chevron.
fn dropdown(ui: &mut egui::Ui, p: &Palette, label: &str, enabled: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    let fill = if enabled && (resp.hovered() || resp.has_focus()) { p.selected } else { p.faint };
    ui.painter().rect_filled(rect, 5.0, fill);
    let color = if enabled { p.text } else { p.text2 };
    let g = widgets::elided(ui, label, &theme::ui(size::UI), color, rect.width() - 36.0);
    ui.painter().galley(egui::pos2(rect.left() + 9.0, rect.center().y - g.size().y / 2.0), g, color);
    if enabled {
        icons::chevron(ui.painter(), egui::pos2(rect.right() - 14.0, rect.center().y + 1.0), 12.0, true, p.text2);
    }
    if resp.has_focus() {
        widgets::focus_ring(ui, rect, p);
    }
    resp
}

/// A dropdown row: a label and, under it, a secondary line (a folder).
fn dropdown_row(ui: &mut egui::Ui, p: &Palette, label: &str, detail: &str, selected: bool) -> egui::Response {
    let h = 40.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), egui::Sense::click());
    let fill = if resp.is_pointer_button_down_on() || selected { Some(p.selected) } else if resp.hovered() { Some(p.faint) } else { None };
    if let Some(f) = fill {
        ui.painter().rect_filled(rect, 4.0, f);
    }
    let w = rect.width() - 16.0;
    let g = widgets::elided(ui, label, &theme::ui(size::UI), p.text, w);
    ui.painter().galley(egui::pos2(rect.left() + 8.0, rect.top() + 4.0), g, p.text);
    let d = widgets::elided(ui, detail, &theme::mono(size::SMALL), p.text2, w);
    ui.painter().galley(egui::pos2(rect.left() + 8.0, rect.top() + 22.0), d, p.text2);
    resp
}

/// D144: Move — Project (the machine's projects), Worktree (optional: the project's known
/// checkouts), and the one sentence saying what happens to the working directory: "The agent
/// will work in <path> from its next turn" where its harness can change it, otherwise "Only
/// where YAAC lists it changes; the agent keeps working in <old path>". The machine is shown,
/// never chosen. Move (Enter) or Cancel (Esc); with nothing movable only Close.
pub(crate) fn move_dialog(ctx: &egui::Context, app: &mut YaacApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(mut d) = app.ui.move_dialog.take() else { return };
    scrim(ctx, &p, "move");
    let dropdown_open = matches!(app.ui.menu, Some(Menu::MoveProject | Menu::MoveWorktree));
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        if dropdown_open {
            app.ui.menu = None;
            app.ui.move_dialog = Some(d);
        }
        return;
    }
    let enter = !dropdown_open && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    let st = &app.client.state;
    let machine = st.target_name(&d.target);
    let projects = d.projects(st);
    let worktrees = d.worktrees(st);
    let project_label = d.project_label(st);
    let worktree_label = d.worktree_label(st);
    let sentence = d.sentence(st);
    let can_move = d.can_move(st);
    let moves = d.moves(st);
    let changes = d.changes_folder(st);
    let label = d.destination().map(|to| yaac_core::moving::label(st, &d.target, &to)).unwrap_or_default();
    let notice = (!changes).then(|| yaac_core::moving::notice(st, &moves.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>(), &label));
    let mut keep = true;
    let mut picked_project: Option<String> = None;
    let mut picked_worktree: Option<Option<String>> = None;
    window("move", &p, ctx).show(ctx, |ui| {
        ui.set_width(460.0);
        ui.label(RichText::new(&d.title).font(theme::bold(size::SECTION + 1.5)));
        ui.add_space(12.0);
        let caption = |ui: &mut egui::Ui, text: &str| {
            ui.add_space(4.0);
            ui.label(widgets::secondary(text, &p));
            ui.add_space(2.0);
        };
        caption(ui, "Machine");
        ui.horizontal(|ui| {
            ui.label(&machine);
            ui.label(widgets::secondary("· a thread stays on its machine", &p));
        });
        if d.blocked.is_none() {
            ui.add_space(6.0);
            caption(ui, "Project");
            let r = dropdown(ui, &p, &project_label, true);
            if r.clicked() {
                app.ui.toggle_menu(Menu::MoveProject);
            }
            let mut open = app.ui.menu == Some(Menu::MoveProject);
            crate::widgets::menu_popup(egui::Popup::from_response(&r), &p).kind(egui::PopupKind::Menu).open_bool(&mut open).close_behavior(egui::PopupCloseBehavior::CloseOnClick).show(|ui| {
                ui.set_width(r.rect.width());
                for c in &projects {
                    if dropdown_row(ui, &p, &c.name, &c.folder, d.project.as_deref() == Some(c.id.as_str())).clicked() {
                        picked_project = Some(c.id.clone());
                    }
                }
            });
            if !open && app.ui.menu == Some(Menu::MoveProject) {
                app.ui.menu = None;
            }
            ui.add_space(6.0);
            caption(ui, "Worktree · optional");
            let r = dropdown(ui, &p, &worktree_label, worktrees.len() > 1);
            if r.clicked() && worktrees.len() > 1 {
                app.ui.toggle_menu(Menu::MoveWorktree);
            }
            let mut open = app.ui.menu == Some(Menu::MoveWorktree);
            crate::widgets::menu_popup(egui::Popup::from_response(&r), &p).kind(egui::PopupKind::Menu).open_bool(&mut open).close_behavior(egui::PopupCloseBehavior::CloseOnClick).show(|ui| {
                ui.set_width(r.rect.width());
                for w in &worktrees {
                    let chosen = if w.own { d.worktree.is_none() } else { d.worktree.as_deref() == Some(w.root.as_str()) };
                    let text = if w.own { format!("{} · the project's own", w.label) } else { w.label.clone() };
                    if dropdown_row(ui, &p, &text, &w.root, chosen).clicked() {
                        picked_worktree = Some((!w.own).then(|| w.root.clone()));
                    }
                }
            });
            if !open && app.ui.menu == Some(Menu::MoveWorktree) {
                app.ui.menu = None;
            }
            if worktrees.len() <= 1 {
                ui.label(widgets::secondary(if worktrees.is_empty() { "This project is not in git." } else { "YAAC knows no other checkout of this project here." }, &p));
            }
        }
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            crate::widgets::icon(ui, 14.0, |pa, c, dd| crate::icons::info(pa, c, dd, p.text2));
            ui.add(egui::Label::new(RichText::new(&sentence).font(theme::ui(size::UI)).color(p.text)).wrap());
        });
        if let Some(why) = &d.skipped {
            ui.add_space(4.0);
            ui.label(widgets::secondary(format!("{why}."), &p));
        }
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            if d.blocked.is_some() {
                if widgets::primary(ui, &p, "Close", Some("Esc")).clicked() || enter {
                    keep = false;
                }
                return;
            }
            let go = ui.add_enabled_ui(can_move, |ui| widgets::primary(ui, &p, "Move", Some("Enter"))).inner;
            if can_move && (go.clicked() || enter) {
                actions.push(Action::Move(moves.clone(), notice.clone()));
                keep = false;
            }
            if widgets::plain(ui, &p, "Cancel", Some("Esc")).clicked() {
                keep = false;
            }
        });
    });
    if let Some(id) = picked_project {
        d.set_project(&id);
        app.ui.menu = None;
    }
    if let Some(w) = picked_worktree {
        d.set_worktree(&app.client.state, w.as_deref());
        app.ui.menu = None;
    }
    if keep {
        app.ui.move_dialog = Some(d);
    } else if dropdown_open {
        app.ui.menu = None;
    }
}

#[cfg(test)]
mod tests {
    //! Keyboard only: each dialog opened, Tab through it, Esc, and Enter where it may confirm.
    use super::*;
    use yaac_core::demo::threads;
    use yaac_core::fork::ForkChoice;

    fn key(k: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    /// One pass of `dialog` alone, with these key presses; what it asked the app to do.
    fn pass(ctx: &egui::Context, app: &mut YaacApp, keys: &[(egui::Key, egui::Modifiers)], dialog: fn(&egui::Context, &mut YaacApp, &mut Vec<Action>)) -> Vec<Action> {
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

    fn setup() -> (egui::Context, YaacApp) {
        let ctx = egui::Context::default();
        let app = crate::app::tests::demo_app(&ctx);
        (ctx, app)
    }

    #[test]
    fn delete_opens_on_cancel_enter_never_deletes_and_esc_cancels() {
        let (ctx, mut app) = setup();
        app.ui.delete = yaac_core::thread_menu::DeleteDialog::new(&app.client.state, &threads::billing());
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
        let before = app.ui.delete.as_ref().map(yaac_core::thread_menu::DeleteDialog::view);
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
        app.ui.delete = yaac_core::thread_menu::DeleteDialog::new(&app.client.state, &threads::billing());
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
        app.ui.archive = yaac_core::thread_menu::ArchiveDialog::new(&app.client.state, &threads::billing());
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
        let native = yaac_core::fork::default_choice(&app.client.state, &fix).expect("a destination");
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
}
