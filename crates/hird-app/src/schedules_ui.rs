//! The Schedules tab (P627, *Proposed*; docs/07-ui.md#schedules-tab): the sidebar's
//! **Threads | Schedules | Desktops** switch, the schedule list, and what a schedule draft adds to the
//! new-thread page (the *when* in front of the sentence, the header's actions, its runs). The
//! model is [`hird_core::schedules`]; this file only paints it.

use egui::{self, Rect, Sense, pos2, vec2};
use hird_core::design::{Interaction, control, icon, row, space, text};
use hird_core::schedules::{self as sched, ScheduleKey, SidebarTab};

use crate::app::{Action, HirdApp};
use crate::ux::{self, Painted};
use crate::ux_side;

const ROW2: f32 = row::TWO;
const HEAD: f32 = row::ONE;
/// The hour field: "08:00" at the sentence's size.
const CLOCK_W: f32 = 64.0;
/// The branch field of a checks *when*.
const BRANCH_W: f32 = 140.0;

/// The switch's width in words.
pub(crate) fn switch_width(ui: &egui::Ui) -> f32 {
    let f = ux::font(text::UI);
    let w = |t: &str| ui.fonts_mut(|x| x.layout_no_wrap(t.to_owned(), f.clone(), egui::Color32::WHITE).size().x);
    w(sched::THREADS) + w(sched::SCHEDULES) + w(sched::DESKTOPS) + 2.0 * w("|") + space::S * 4.0
}

/// **Threads | Schedules | Desktops**: plain text, the active word in the normal colour, the other muted,
/// no box. In `rect` too narrow for the words it is three icons.
pub(crate) fn switch(ui: &mut egui::Ui, app: &HirdApp, rect: Rect, actions: &mut Vec<Action>) {
    let p = app.p;
    let active = app.ui.sidebar_tab;
    let words = rect.width() >= switch_width(ui);
    let f = ux::font(text::UI);
    let mut x = rect.left();
    for (i, tab) in [SidebarTab::Threads, SidebarTab::Schedules, SidebarTab::Desktops].into_iter().enumerate() {
        let anchor = format!("sidebar.bar.tab.{}", tab.label().to_lowercase());
        let on = tab == active;
        let (hit, painted) = if words {
            if i > 0 {
                let bar = ui.painter().text(pos2(x, rect.center().y), egui::Align2::LEFT_CENTER, "|", f.clone(), p.text2);
                x = bar.right() + space::S;
            }
            let g = ui.fonts_mut(|fx| fx.layout_no_wrap(tab.label().to_owned(), f.clone(), p.text));
            let hit = Rect::from_min_size(pos2(x, rect.top()), vec2(g.size().x, rect.height()));
            x = hit.right() + space::S;
            (hit, None)
        } else {
            let hit = Rect::from_min_size(pos2(x, rect.center().y - row::ICON_HIT / 2.0), egui::Vec2::splat(row::ICON_HIT));
            x = hit.right();
            (hit, Some(match tab { SidebarTab::Threads => icon::COMMENT, SidebarTab::Schedules => icon::CLOCK, SidebarTab::Desktops => icon::MONITOR }))
        };
        let resp = ux::interact(ui, hit, egui::Id::unique(&anchor), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, on, tab.label()));
        let st = ux_side::state(&resp, &anchor);
        let ink = if on || st.hovered { p.text } else { p.text2 };
        let visual = match painted {
            Some(glyph) => {
                // Like the words: the active one in the normal colour, the other muted.
                if st.hovered && !on {
                    ui.painter().rect_filled(hit.shrink(2.0), hird_core::design::radius::CONTROL, p.hover);
                }
                ux::glyph(ui.painter(), hit.center(), row::ICON, glyph, ink);
                hit
            }
            None => ui.painter().text(pos2(hit.left(), hit.center().y), egui::Align2::LEFT_CENTER, tab.label(), f.clone(), ink),
        };
        if st.focused {
            ux::focus_ring(ui.painter(), hit, p.focus);
        }
        ux_side::record_visible(ui, anchor, Painted { visual, hit, text: Some(visual) });
        if resp.on_hover_text(tab.label()).clicked() && !on {
            actions.push(Action::SidebarTab(tab));
        }
    }
}

/// The list of schedules, grouped like the thread list, filtered by the search field.
pub(crate) fn list(ui: &mut egui::Ui, app: &mut HirdApp, now: i64, area: Rect, actions: &mut Vec<Action>) {
    let p = app.p;
    let open = app.client.open_schedule_key();
    let secs = sched::sections(&app.client.state, &app.ui.search, now, open.as_ref());
    if secs.is_empty() {
        let r = Rect::from_min_size(area.min + vec2(row::INSET + row::PAD_X, space::S), vec2(area.width() - (row::INSET + row::PAD_X) * 2.0, HEAD));
        ui.painter().text(r.left_center(), egui::Align2::LEFT_CENTER, sched::EMPTY, ux::font(text::CAPTION), p.text2);
        ux_side::record_visible(ui, "sidebar.schedules.empty", ux_side::passive(Painted { visual: r, hit: r, text: Some(r) }));
        return;
    }
    let inner = area.shrink2(vec2(row::INSET, 0.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        egui::ScrollArea::vertical().id_salt("schedules-list").auto_shrink([false, false]).show(ui, |ui| {
            for (n, s) in secs.iter().enumerate() {
                if n > 0 {
                    ui.add_space(space::S);
                }
                let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEAD), Sense::hover());
                let label = if app.client.state.targets.len() > 1 { format!("{} · {}", s.left, s.machine) } else { s.left.clone() };
                ui.painter().text(pos2(head.left() + row::PAD_X, head.center().y), egui::Align2::LEFT_CENTER, &label, ux::font(text::CAPTION), p.text2);
                ux_side::record_visible(ui, format!("sidebar.schedules.group.{}", s.id), ux_side::passive(Painted { visual: head, hit: head, text: Some(head) }));
                for r in &s.rows {
                    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW2), Sense::hover());
                    schedule_row(ui, app, r, rect, actions);
                }
            }
        });
    });
}

fn schedule_row(ui: &mut egui::Ui, app: &HirdApp, r: &sched::ScheduleRow, rect: Rect, actions: &mut Vec<Action>) {
    let p = app.p;
    let anchor = format!("sidebar.schedule.{}", r.key.id);
    let resp = ux::interact(ui, rect, egui::Id::unique(&anchor), Sense::click());
    let mut st = ux_side::state(&resp, &anchor);
    st.selected = r.selected;
    let view = sched::row_view(&app.client.state, r);
    let painted = ux_side::view_row_with_action(ui, &p, rect, st, &view, 0, 0.0);
    if r.mark == sched::ScheduleMark::Clock {
        crate::thread::wake_clock(ui.painter(), painted.lead.center(), p.text2);
    }
    ux_side::record_visible(ui, anchor, painted.row);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, r.selected, &r.title));
    let resp = match &r.note {
        Some(note) => resp.on_hover_text(note),
        None => resp,
    };
    if resp.clicked() {
        actions.push(Action::OpenSchedule(r.key.clone()));
    }
}

/// A schedule draft's *when* before the new-thread sentence: "Every ‹weekday ▾› at ‹08:00›,"
/// or, where the target reads forge events, "‹When checks fail on ▾› ‹main›," (P627). The
/// first word is then a menu of the *when* kinds.
pub(crate) fn when_line(ui: &mut egui::Ui, app: &mut HirdApp, draft_id: u64, rect: Rect) {
    let p = app.p;
    let Some(d) = app.client.state.new_threads.iter().find(|d| d.id == draft_id).cloned() else { return };
    let Some(form) = d.schedule.clone() else { return };
    let kinds = sched::when_kinds(&app.client.state, d.target.as_ref());
    let font = crate::theme::ui(text::SECTION.size);
    let days = sched::days_selector(&form.days);
    let zone = sched::form_zone(&app.client.state, &form).unwrap_or_default();
    let lead = match &form.forge {
        None => "Every".to_owned(),
        Some(event) => sched::FORGE_EVENTS.iter().find(|(e, _)| e == event).map_or_else(|| event.to_string(), |(_, w)| (*w).to_owned()),
    };
    // Centred like the sentence under it: measured, then placed.
    let measure = |ui: &egui::Ui, t: &str, f: &egui::FontId| ui.fonts_mut(|x| x.layout_no_wrap(t.to_owned(), f.clone(), p.text).size().x);
    let pad = ui.spacing().button_padding.x * 2.0;
    let lead_w = measure(ui, &lead, &font) + if kinds.len() > 1 { pad } else { 0.0 };
    let width = lead_w + match &form.forge {
        None => measure(ui, &days, &font) + pad + measure(ui, "at", &font) + CLOCK_W
            + if zone.is_empty() { 0.0 } else { measure(ui, &zone, &theme_caption()) + space::S } + space::S * 3.0,
        Some(hird_protocol::ForgeEventKind::ChecksFailed) => BRANCH_W + space::S,
        Some(_) => 0.0,
    } + measure(ui, ",", &font) + space::S;
    let left = (rect.center().x - width / 2.0).max(rect.left());
    let rect = Rect::from_min_max(pos2(left, rect.top()), rect.max);
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = space::S;
        let words = |ui: &mut egui::Ui, t: &str| {
            ui.label(egui::RichText::new(t).font(font.clone()).color(p.text2));
        };
        if kinds.len() > 1 {
            let r = ui.add(egui::Button::new(egui::RichText::new(&lead).font(font.clone()).color(p.text2)).fill(p.faint))
                .on_hover_text("When it runs: days and an hour, or an event on the project's repository");
            crate::anchors::record(ui.ctx(), "draft.schedule.kind", crate::anchors::Anchor { visual: r.rect, hit: Some(r.rect), text: None });
            egui::Popup::menu(&r).show(|ui| {
                for (id, label) in &kinds {
                    let on = form.forge.as_ref().map_or_else(|| id == "weekly", |e| e.as_str() == id);
                    if ui.selectable_label(on, *label).clicked() {
                        let id = id.clone();
                        set_form(app, draft_id, |f| sched::set_kind(f, &id));
                    }
                }
            });
        } else {
            words(ui, &lead);
        }
        match &form.forge {
            None => {
                let r = ui.add(egui::Button::new(egui::RichText::new(&days).font(font.clone()).color(p.text)).fill(p.faint))
                    .on_hover_text("The days it runs");
                crate::anchors::record(ui.ctx(), "draft.schedule.days", crate::anchors::Anchor { visual: r.rect, hit: Some(r.rect), text: None });
                egui::Popup::menu(&r).show(|ui| {
                    for (label, set) in sched::DAY_SETS {
                        if ui.selectable_label(form.days == set, label).clicked() {
                            set_form(app, draft_id, |f| f.days = set.to_vec());
                        }
                    }
                    ui.separator();
                    for day in 1..=7u8 {
                        let mut on = form.days.contains(&day);
                        if ui.checkbox(&mut on, sched::day_name(day)).changed() {
                            set_form(app, draft_id, |f| f.toggle_day(day));
                        }
                    }
                });
                words(ui, "at");
                let id = egui::Id::unique(("schedule-clock", draft_id));
                let mut typed = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| form.clock());
                let field = ui.add(egui::TextEdit::singleline(&mut typed).font(font.clone()).desired_width(CLOCK_W).align(egui::Align2::CENTER_CENTER));
                crate::anchors::record(ui.ctx(), "draft.schedule.clock", crate::anchors::Anchor { visual: field.rect, hit: Some(field.rect), text: None });
                if field.changed() {
                    ui.data_mut(|d| d.insert_temp(id, typed.clone()));
                }
                // A time that does not parse is dropped: the field shows the saved one again.
                if field.lost_focus() {
                    set_form_checked(app, draft_id, &typed);
                    ui.data_mut(|d| d.remove::<String>(id));
                }
                if !zone.is_empty() {
                    ui.label(egui::RichText::new(zone).font(theme_caption()).color(p.text2));
                }
            }
            Some(hird_protocol::ForgeEventKind::ChecksFailed) => {
                let mut branch = form.branch.clone();
                let field = ui.add(egui::TextEdit::singleline(&mut branch).font(font.clone()).desired_width(BRANCH_W).hint_text("branch"));
                crate::anchors::record(ui.ctx(), "draft.schedule.branch", crate::anchors::Anchor { visual: field.rect, hit: Some(field.rect), text: None });
                if field.changed() {
                    set_form(app, draft_id, |f| f.branch = branch.chars().take(200).collect());
                }
            }
            Some(_) => {}
        }
        words(ui, ",");
    });
}

fn theme_caption() -> egui::FontId {
    crate::theme::ui(text::CAPTION.size)
}

fn set_form_checked(app: &mut HirdApp, draft_id: u64, typed: &str) -> bool {
    let mut ok = false;
    set_form(app, draft_id, |f| ok = f.set_clock(typed));
    ok
}

fn set_form(app: &mut HirdApp, draft_id: u64, change: impl FnOnce(&mut sched::ScheduleForm)) {
    if let Some(f) = app.client.state.new_threads.iter_mut().find(|d| d.id == draft_id).and_then(|d| d.schedule.as_mut()) {
        change(f);
        if matches!(f.status, sched::FormStatus::Failed(_)) {
            f.status = sched::FormStatus::Editing;
        }
    }
}

/// Under the sentence: the run mode, what saving said, the header's actions and the runs.
pub(crate) fn below(ui: &mut egui::Ui, app: &mut HirdApp, draft_id: u64, now: i64, rect: Rect, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(d) = app.client.state.new_threads.iter().find(|d| d.id == draft_id).cloned() else { return };
    let Some(form) = d.schedule.clone() else { return };
    let zone = app.client.state.hub.effective_time_zone.as_deref().and_then(hird_core::time::Zone::named).unwrap_or_else(crate::app::host_zone);
    let header = sched::header(&app.client.state, &d, zone);
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.y = space::S;
        let f = ux::font(text::UI);
        let measure = |ui: &egui::Ui, t: &str| ui.fonts_mut(|x| x.layout_no_wrap(t.to_owned(), f.clone(), p.text).size().x);
        let radio = ui.spacing().icon_width + ui.spacing().icon_spacing;
        let w = sched::RUN_MODES.iter().map(|(_, l)| measure(ui, l) + radio).sum::<f32>() + space::M;
        ui.allocate_ui_with_layout(vec2(w, control::HEIGHT), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = space::M;
            for (mode, label) in sched::RUN_MODES {
                let on = form.run_mode == mode;
                let r = ui.radio(on, label);
                crate::anchors::record(ui.ctx(), format!("draft.schedule.run.{}", mode_id(&mode)), crate::anchors::Anchor { visual: r.rect, hit: Some(r.rect), text: None });
                if r.clicked() && !on {
                    set_form(app, draft_id, |f| f.run_mode = mode.clone());
                }
            }
        });
        let mut title = form.title.clone();
        let t = ui.add(egui::TextEdit::singleline(&mut title).hint_text("Title (the prompt's first line when empty)").desired_width(320.0));
        if t.changed() {
            set_form(app, draft_id, |f| f.title = title);
        }
        match &form.status {
            sched::FormStatus::Failed(why) => {
                ui.label(egui::RichText::new(why).font(theme_caption()).color(p.failed));
            }
            sched::FormStatus::Saving => {
                ui.label(egui::RichText::new("Saving…").font(theme_caption()).color(p.text2));
            }
            sched::FormStatus::Editing => {
                if let Some(next) = &header.next {
                    ui.label(egui::RichText::new(next).font(theme_caption()).color(p.text2));
                }
            }
        }
        if let Some(key) = sched::key_of(&d) {
            let paused = sched::find(&app.client.state, &key).is_some_and(|s| s.paused);
            let pad = ui.spacing().button_padding.x * 2.0;
            let w = ["Run now", header.pause.unwrap_or(""), "Delete"].iter().map(|t| measure(ui, t) + pad).sum::<f32>() + space::S * 2.0;
            ui.allocate_ui_with_layout(vec2(w, control::HEIGHT), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = space::S;
                if header.run_now && action_button(ui, "Run now", "draft.schedule.runNow").clicked() {
                    actions.push(Action::RunScheduleNow(key.clone()));
                }
                if let Some(word) = header.pause
                    && action_button(ui, word, "draft.schedule.pause").clicked()
                {
                    actions.push(Action::PauseSchedule(key.clone(), !paused));
                }
                if header.delete && action_button(ui, "Delete", "draft.schedule.delete").clicked() {
                    actions.push(Action::DeleteSchedule(key.clone()));
                }
            });
            runs(ui, app, &key, now, zone, actions);
        }
    });
}

fn mode_id(mode: &hird_protocol::ScheduleRunMode) -> &'static str {
    match mode {
        hird_protocol::ScheduleRunMode::SameThread => "same",
        _ => "new",
    }
}

fn action_button(ui: &mut egui::Ui, label: &str, anchor: &str) -> egui::Response {
    let r = ui.button(label);
    crate::anchors::record(ui.ctx(), anchor.to_owned(), crate::anchors::Anchor { visual: r.rect, hit: Some(r.rect), text: None });
    r
}

/// **Runs**: the threads it started, as ordinary rows; opening one goes to that thread.
fn runs(ui: &mut egui::Ui, app: &mut HirdApp, key: &ScheduleKey, now: i64, zone: hird_core::time::Zone, actions: &mut Vec<Action>) {
    let p = app.p;
    let runs = sched::runs(&app.client.state, key);
    let skipped = sched::find(&app.client.state, key).map(|s| s.runs.iter().take(5).filter(|r| r.outcome != hird_protocol::ScheduleRunOutcome::Started).cloned().collect::<Vec<_>>()).unwrap_or_default();
    ui.add_space(space::S);
    ui.label(egui::RichText::new(format!("Runs · {}", runs.len())).font(theme_caption()).color(p.text2));
    for r in skipped {
        let at = hird_core::time::secs(&r.at).map_or_else(|| r.at.to_string(), |t| hird_core::time::moment_in(t, zone));
        let what = match r.outcome {
            hird_protocol::ScheduleRunOutcome::Skipped => "skipped",
            _ => "failed",
        };
        let text = r.message.map_or_else(|| format!("{at} · {what}"), |m| format!("{at} · {what}: {m}"));
        ui.label(egui::RichText::new(text).font(theme_caption()).color(p.text2));
    }
    let width = ui.available_width().min(hird_core::design::shell::CHAT_DEFAULT_WIDTH * 0.6);
    for k in runs.iter().take(20) {
        let title = app.client.state.summary(k).map_or_else(String::new, |s| s.title.clone());
        let age = app.client.state.summary(k).and_then(|s| hird_core::time::secs(&s.updated_at)).map(|t| hird_core::time::short_age(now - t)).unwrap_or_default();
        let (rect, resp) = ui.allocate_exact_size(vec2(width, row::ONE), Sense::click());
        let anchor = format!("draft.schedule.run.{}", k.thread);
        let st: Interaction = ux_side::state(&resp, &anchor);
        ux::row_back(ui.painter(), &p, rect, st);
        ui.painter().text(pos2(rect.left() + row::PAD_X, rect.center().y), egui::Align2::LEFT_CENTER, &title, ux::font(text::UI), p.text);
        ui.painter().text(pos2(rect.right() - row::PAD_X, rect.center().y), egui::Align2::RIGHT_CENTER, &age, ux::font(text::CAPTION), p.text2);
        ux_side::record_visible(ui, anchor, Painted { visual: rect, hit: rect, text: Some(rect) });
        if resp.clicked() {
            actions.push(Action::Open(k.clone()));
        }
    }
}
