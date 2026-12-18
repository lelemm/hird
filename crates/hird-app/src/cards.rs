//! The cards that need the user — approval, question, permission, form — in every request
//! state, and the budget notice (spec-shell §4): the popup fill, a 2 px accent in the attention
//! colour, padding 16; origin, title, the command, one caption line, actions. Never amber
//! text. Keys act only while the card has focus.

use egui::{self, Key, Modifiers};
use hird_core::ThreadKey;
use hird_core::agents::root_of;
use hird_core::attention::Mark;
use hird_core::permission::{self, PermissionDecision};
use hird_core::requests::{self, CardState, card_state, decision_keys, started_by_agent};
use hird_core::transcript::Transcript;
use hird_protocol::{
    ApprovalAnswer, DecisionKind, ItemBody, QuestionAnswer, QuestionAnswers, RequestBody, RequestItem, RequestResponse,
};

use crate::app::Action;
use crate::theme::{self, size};
use crate::thread::View;
use crate::ux::{self, GroupButton};
use crate::ux_side;
use hird_core::design::sheet::ButtonVariant::{Primary, Quiet};
use crate::widgets;

pub(crate) fn show(ui: &mut egui::Ui, v: &mut View<'_>, viewing: &ThreadKey, key: &ThreadKey, t: &Transcript, index: usize, now: i64, actions: &mut Vec<Action>) {
    let item = &t.items()[index];
    match &item.body {
        ItemBody::Request(r) => request(ui, v, viewing, key, t, item, r, now, actions),
        ItemBody::ToolCall(_) => {
            if let Some(card) = hird_core::workflow::card(v.state, key, item) {
                workflow(ui, v, key, item, card, actions);
            }
        }
        ItemBody::Notice(n) => budget(ui, v, key, &n.text, item, actions),
        ItemBody::MeshClone(c) => clone_card(ui, v, key, item, c, actions),
        _ => {}
    }
}

/// A project being cloned onto another machine for a worker (cross-machine-projects): where it
/// stands, how much of the repository has been sent, and **Cancel** while it can be.
fn clone_card(ui: &mut egui::Ui, v: &View<'_>, key: &ThreadKey, item: &hird_protocol::Item, c: &hird_protocol::MeshCloneItem, actions: &mut Vec<Action>) {
    use hird_protocol::MeshClonePhase as P;
    let p = v.p;
    let edge = match c.phase {
        P::Failed | P::Cancelled => p.failed,
        P::Uncertain | P::Asking => p.needs,
        P::Done => p.done,
        _ => p.running,
    };
    widgets::card(ui, &p, edge, |ui| {
        ui.label(egui::RichText::new(format!("{} on {}", c.project, c.target_name)).font(theme::bold(size::UI)));
        ui.label(&c.text);
        if let (Some(sent), Some(total)) = (c.sent, c.total) && total > 0 {
            #[allow(clippy::cast_precision_loss, reason = "a progress fraction")]
            crate::dialog_ui::progress(ui, &p, Some(sent as f64 / total as f64));
        }
        if c.cancellable {
            let cancel = crate::ux::small_button(ui, &p, "Cancel");
            crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.card.{}.clone:cancel", item.id),
                crate::anchors::Anchor { visual: cancel.rect, hit: Some(cancel.rect), text: None });
            if cancel.clicked() {
                actions.push(Action::CancelClone(key.clone(), c.clone_id.clone()));
            }
        }
    });
}

fn workflow(ui: &mut egui::Ui, v: &View<'_>, key: &ThreadKey, item: &hird_protocol::Item, card: &hird_protocol::WorkflowCard, actions: &mut Vec<Action>) {
    use hird_protocol::WorkflowState;
    let p = v.p;
    let edge = match card.state {
        WorkflowState::Running => p.running,
        WorkflowState::Failed => p.failed,
        WorkflowState::Done => p.done,
        _ => p.text2,
    };
    widgets::card(ui, &p, edge, |ui| {
        ui.label(egui::RichText::new(&card.name).font(theme::bold(size::UI + 0.5)));
        ui.label(widgets::secondary(hird_core::workflow::label(&card.state), &p));
        if let Some(description) = &card.description {
            ui.label(description);
        }
        for phase in &card.phases {
            ui.label(egui::RichText::new(&phase.label).font(theme::bold(size::UI)));
            for agent in &phase.agents {
                let status = hird_core::workflow::agent_summary(&agent.state, agent.duration_ms);
                ui.label(format!("{} · {status}", agent.label));
            }
        }
        if let Some(result) = &card.result {
            ui.add_space(4.0);
            ui.label(result);
        }
        if hird_core::workflow::can_stop(v.state, key, &item.id) {
            if v.ui.workflow_stop_confirm.as_ref().is_some_and(|(thread, id)| thread == key && id == &item.id) {
                ui.label(hird_core::workflow::STOP_CONFIRM);
                let buttons = [GroupButton::new(Primary, hird_core::workflow::STOP, None), GroupButton::new(Quiet, hird_core::workflow::STOP_CANCEL, None)];
                for (index, button) in ux::action_group(ui, &p, &buttons, None, None).decisions {
                    let action = if index == 0 { "confirm" } else { "cancel" };
                    ux_side::record_visible(ui, format!("transcript.workflow.{}.{}", item.id, action), ux::Painted::same(button.rect));
                    if button.clicked() {
                        actions.push(if index == 0 {
                            Action::WorkflowStop(key.clone(), item.id.clone())
                        } else {
                            Action::WorkflowStopCancel(key.clone(), item.id.clone())
                        });
                    }
                }
            } else {
                let button = card_button(ui, &p, false, hird_core::workflow::STOP, None);
                ux_side::record_visible(ui, format!("transcript.workflow.{}.stop", item.id), ux::Painted::same(button.rect));
                if button.clicked() {
                    actions.push(Action::WorkflowStopAsk(key.clone(), item.id.clone()));
                }
            }
        }
    });
}

fn budget(ui: &mut egui::Ui, v: &mut View<'_>, key: &ThreadKey, text: &str, item: &hird_protocol::Item, actions: &mut Vec<Action>) {
    let p = v.p;
    let root = root_of(v.state, key);
    let exhausted = root.as_ref().and_then(|r| v.state.budgets.get(r)).is_some_and(|b| b.exhausted);
    let edge = if exhausted { p.needs } else { p.text2 };
    let focus = v.ui.focus_card.as_ref() == Some(&item.id);
    widgets::card(ui, &p, edge, |ui| {
        ui.horizontal_top(|ui| {
            widgets::mark(ui, &p, if exhausted { Mark::Paused } else { Mark::Done }, 18.0);
            ui.vertical(|ui| {
                let (head, rest) = text.split_once(':').unwrap_or((text, ""));
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.label(egui::RichText::new(format!("{head}:")).font(theme::bold(size::UI + 0.5)));
                    ui.label(egui::RichText::new(rest).font(theme::ui(size::UI + 0.5)));
                });
                if !exhausted {
                    ui.label(widgets::secondary("Continued · the orchestration has a new allowance.", &p));
                    return;
                }
                ui.add_space(8.0);
                let buttons = [
                    GroupButton::new(Primary, hird_core::agents::CONTINUE_TURNS, Some("Enter")),
                    GroupButton::new(Quiet, hird_core::agents::REVIEW_WORKERS, None),
                    GroupButton::new(Quiet, hird_core::agents::CHANGE_BUDGETS, None),
                ];
                let group = ux::action_group(ui, &p, &buttons, None, None);
                if focus && focus_actions(ui, &group.decisions) {
                    v.ui.focus_card = None;
                }
                for (index, button) in group.decisions {
                    let action = ["continue", "review", "change"][index];
                    ux_side::record_visible(ui, format!("transcript.budget.{}.{}", item.id, action), ux::Painted::same(button.rect));
                    if button.clicked() {
                        match index {
                            0 => {
                                if let Some(r) = &root {
                                    actions.push(Action::ContinueBudget(r.clone()));
                                }
                            }
                            1 => actions.push(Action::Panel(hird_core::agents::PanelInput::Dock)),
                            _ => {
                                v.ui.open_budget_menu = true;
                                actions.push(Action::Panel(hird_core::agents::PanelInput::Dock));
                            }
                        }
                    }
                }
            });
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn request(ui: &mut egui::Ui, v: &mut View<'_>, viewing: &ThreadKey, key: &ThreadKey, t: &Transcript, item: &hird_protocol::Item, r: &RequestItem, now: i64, actions: &mut Vec<Action>) {
    use hird_core::design::{row, space, text};

    let p = v.p;
    let may_act = v.state.may_answer(key);
    let local = t.local_answers.get(&r.request_id).map(|l| l.summary.as_str());
    let target = v.state.target_name(&key.target);
    let st = card_state(r, may_act, v.state.client_id.as_ref(), local, &target, now);
    if let CardState::Automatic { text, detail } = &st {
        automatic(ui, v, item, text, detail);
        return;
    }
    if st == CardState::Dismissed {
        v.ui.questions.remove(&(key.clone(), r.request_id.clone()));
        ui.label(widgets::secondary(requests::DISMISSED, &p));
        return;
    }
    let perm = permission::parse(&r.body);
    let edge = match &st {
        CardState::Pending { .. } | CardState::OutcomeUnknown => p.needs,
        CardState::Confirmed { .. } => p.done,
        _ => p.text2,
    };
    let top = ui.next_widget_position();
    widgets::card(ui, &p, edge, |ui| {
        let mut view_item;
        let item = if viewing != key {
            let origin = hird_core::copies::origin(v.state, key);
            // A wrapped row takes its height from interact_size when it is created: the small
            // button's 24.
            let interact = ui.spacing().interact_size.y;
            ui.spacing_mut().interact_size.y = hird_core::design::control::HEIGHT_SMALL;
            ui.horizontal_wrapped(|ui| {
                // One caption run, its words a space apart, the worker's name the link to its
                // thread (spec-shell §4); then 8, then Open.
                ui.spacing_mut().item_spacing.x = 0.0;
                let (range, worker) = &origin.link;
                let before = ui.label(widgets::secondary(&origin.text[..range.start], &p));
                let agent = hird_core::agentcall::InlineAgent::thread(v.state, v.attention, worker);
                let link = format!("transcript.card.{}.originLink", r.request_id);
                let name = crate::agents_ui::inline_name(ui, &p, &agent, &origin.text[range.clone()], text::CAPTION, &link, true)
                    .on_hover_text(requests::OPEN_WORKER_TOOLTIP);
                let after = ui.label(widgets::secondary(&origin.text[range.end..], &p));
                // The shaped run's box (the caption font's row), not the 24 row.
                let row_h = ui.fonts_mut(|f| f.row_height(&theme::ui(hird_core::design::text::CAPTION.size)));
                let ink = |r: egui::Rect| egui::Rect::from_center_size(r.center(), egui::vec2(r.width(), row_h));
                let run = ink(before.rect.union(name.rect).union(after.rect));
                crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.card.{}.origin", r.request_id), crate::anchors::Anchor { visual: run, hit: None, text: Some(run) });
                if name.clicked() {
                    actions.push(Action::OpenAt(worker.clone(), Some(item.id.clone())));
                }
                ui.add_space(hird_core::design::space::S);
                // A small button (24 high, caption, 8 each side), like the card's other helper.
                let open = crate::ux::small_button(ui, &p, requests::OPEN_WORKER).on_hover_text(requests::OPEN_WORKER_TOOLTIP);
                let rect = open.rect;
                crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.card.{}.openWorker", r.request_id), crate::anchors::Anchor { visual: rect, hit: Some(rect), text: Some(small_text(ui, rect, requests::OPEN_WORKER)) });
                if open.clicked() {
                    actions.push(Action::OpenAt(key.clone(), Some(item.id.clone())));
                }
            });
            ui.spacing_mut().interact_size.y = interact;
            view_item = item.clone();
            view_item.id = hird_core::copies::copy_id(key, &item.id);
            &view_item
        } else { item };
        if let Some(place) = hird_core::copies::answered_where(v.state, key, r, viewing) {
            ui.label(widgets::secondary(place, &p));
        }
        let title = match (&r.body, &perm) {
            (_, Some(_)) => "This agent wants to work with other agents".to_owned(),
            (RequestBody::BrowserPermission(_), _) => requests::BROWSER_PERMISSION_TITLE.to_owned(),
            (RequestBody::DashboardAccess(_), _) => requests::DASHBOARD_ACCESS_TITLE.to_owned(),
            (RequestBody::Approval(a), _) => requests::approval_title(a).to_owned(),
            (RequestBody::Question(_), _) => requests::QUESTION_TITLE.to_owned(),
            (RequestBody::Form(_), _) => "Form".to_owned(),
            (RequestBody::Dialog(d), _) => d.title.clone(),
            (RequestBody::ScheduleProposal(_), _) => hird_core::schedules::proposal_view(v.state, key, &r.body)
                .map_or_else(|| hird_core::schedules::PROPOSED.to_owned(), |x| x.title),
            _ => "Request".to_owned(),
        };
        match &st {
            CardState::Pending { actionable } => {
                // The title: row title 14 bold, the request's kind as a glyph in a 16 slot. One 20
                // line: a wrapped row's height comes from interact_size when it is created.
                let interact = ui.spacing().interact_size.y;
                ui.spacing_mut().interact_size.y = hird_core::design::text::ROW_TITLE.line;
                ui.horizontal_wrapped(|ui| {
                    use hird_core::design::{icon, row, text};
                    ui.spacing_mut().item_spacing.x = row::GAP;
                    // One 20-high line (row title 14/20).
                    ui.spacing_mut().interact_size.y = text::ROW_TITLE.line;
                    let glyph = match &r.body {
                        RequestBody::Approval(_) => icon::TERMINAL,
                        RequestBody::ScheduleProposal(_) => icon::CLOCK,
                        _ => icon::QUESTION,
                    };
                    let (slot, _) = ui.allocate_exact_size(egui::Vec2::splat(row::SLOT), egui::Sense::hover());
                    crate::ux::glyph(ui.painter(), slot.center(), row::ICON, glyph, p.text2);
                    // 20 lines (a label would take the 26 interact height); a long title wraps.
                    let mut job = egui::text::LayoutJob::simple(title.clone(), crate::ux::font(text::ROW_TITLE), p.text, ui.available_width());
                    if let Some(sec) = job.sections.first_mut() {
                        sec.format.line_height = Some(text::ROW_TITLE.line);
                    }
                    let g = ui.fonts_mut(|f| f.layout_job(job));
                    let lines = g.rows.len().max(1) as f32;
                    let (line, _) = ui.allocate_exact_size(egui::vec2(g.size().x, text::ROW_TITLE.line * lines), egui::Sense::hover());
                    // The ink box: the font's row height on each 20 line (its text, not the line).
                    let row_h = ui.fonts_mut(|f| f.row_height(&crate::ux::font(text::ROW_TITLE)));
                    let ink_h = row_h + text::ROW_TITLE.line * (lines - 1.0);
                    let ink = egui::Rect::from_min_size(egui::pos2(line.left(), line.center().y - ink_h / 2.0), egui::vec2(g.size().x, ink_h));
                    let glyphs_at = egui::pos2(line.left(), line.top());
                    ui.painter().galley(glyphs_at, g, p.text);
                    crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.card.{}.title", r.request_id), crate::anchors::Anchor { visual: ink, hit: None, text: Some(ink) });
                });
                ui.spacing_mut().interact_size.y = interact;
                if let RequestBody::Dialog(d) = &r.body {
                    crate::dialog_ui::source(ui, &p, d, &target);
                }
                let waiting_for_stop = requests::dismissal_waiting_for_stop(r);
                if let Some(dismissal) = t.dismissal(r).or(waiting_for_stop.then_some(requests::Dismissal::Sending)) {
                    body_summary(ui, v, r, perm.as_ref());
                    ui.label(dismissal.status(waiting_for_stop));
                    if dismissal == requests::Dismissal::Unknown {
                        if waiting_for_stop { ui.label(requests::DISMISS_STOP_PENDING); }
                        if card_button(ui, &p, false, requests::UNKNOWN_CHECK, None).clicked() {
                            actions.push(Action::CheckLatest(key.clone()));
                        }
                    }
                    return;
                }
                if !actionable {
                    body_summary(ui, v, r, perm.as_ref());
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        widgets::mark(ui, &p, Mark::NeedsYou, 14.0);
                        ui.label(widgets::secondary(requests::WAITING_ELSEWHERE, &p));
                    });
                    return;
                }
                match (&r.body, &perm) {
                    (_, Some(pr)) => permission_body(ui, v, viewing, key, r, pr, item, actions),
                    (RequestBody::Approval(a), _) => {
                        command_details(ui, v, a, item.id.as_str(), v.state.project_of(key).map(|p| p.folder.as_str()));
                        let explaining = a.command_explanation.is_none() && requests::explanation_input(a).is_some() && v.state.hub.explanations.main.is_some() && t.explanations.get(&r.request_id) != Some(&false);
                        for line in requests::approval_lines(a, explaining, started_by_agent(t, &item.turn_id)) {
                            match line {
                                requests::ApprovalLine::Explaining => { ui.label(widgets::secondary(requests::EXPLAINING, &p)); }
                                requests::ApprovalLine::Change(change) => {
                                    ui.label(egui::RichText::new(change).font(theme::mono(hird_core::design::text::MONO.size)).color(p.text2));
                                }
                                requests::ApprovalLine::Note(note) => { ui.label(widgets::secondary(note, &p)); }
                                requests::ApprovalLine::Metadata { folder, actor } => {
                                    ui.add_space(space::XS);
                                    let interact = ui.spacing().interact_size.y;
                                    ui.spacing_mut().interact_size.y = text::CAPTION.line;
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = space::XS;
                                        if let Some(folder) = folder {
                                            let (slot, _) = ui.allocate_exact_size(egui::Vec2::splat(text::CAPTION.line), egui::Sense::hover());
                                            crate::ux::glyph(ui.painter(), slot.center(), text::CAPTION.size, hird_core::design::icon::FOLDER, p.text2);
                                            ui.label(widgets::secondary(folder, &p));
                                        }
                                        if let Some(actor) = actor {
                                            ui.label(widgets::secondary(actor, &p));
                                        }
                                    });
                                    ui.spacing_mut().interact_size.y = interact;
                                }
                            }
                        }
                        ui.add_space(hird_core::design::space::M - hird_core::design::space::XS);
                        // The helper link at the actions' right end, when no model explains commands.
                        let helper = a.command_explanation.is_none() && requests::explanation_input(a).is_some() && v.state.hub.explanations.main.is_none();
                        approval_buttons(ui, v, viewing, key, r, &a.decisions, item, helper, actions);
                    }
                    (RequestBody::Question(q), _) => question_body(ui, v, viewing, key, r, q, item, actions),
                    (RequestBody::Dialog(d), _) => dialog_body(ui, v, viewing, key, r, d, actions),
                    (RequestBody::ScheduleProposal(_), _) => proposal_body(ui, v, viewing, key, r, item, actions),
                    (RequestBody::BrowserPermission(b), _) => {
                        let text = requests::browser_permission_text(b, &target, true);
                        allow_deny_body(ui, v, viewing, key, r, &text, "browser", item, actions,
                            |allow| hird_protocol::RequestResponse::BrowserPermission(hird_protocol::BrowserPermissionAnswer { allow }));
                    }
                    // Only the user answers it (docs/19, Who may write).
                    (RequestBody::DashboardAccess(d), _) => {
                        let text = requests::dashboard_access_text(d, true);
                        allow_deny_body(ui, v, viewing, key, r, &text, "dashboard", item, actions,
                            |allow| hird_protocol::RequestResponse::DashboardAccess(hird_protocol::DashboardAccessAnswer { allow }));
                    }
                    (RequestBody::Form(f), _) => {
                        ui.label(&f.message);
                        ui.label(widgets::secondary("This form must be answered in the harness itself.", &p));
                    }
                    _ => {
                        ui.label(widgets::secondary("This request must be answered in the harness itself.", &p));
                    }
                }
                if let Some(eligible) = requests::question_dismissible(r) {
                    let button = |ui: &mut egui::Ui, id: &str, label: &str, variant, enabled| {
                        let response = ux::button(ui, &p, &ux::ButtonText { variant, label, hint: None }, enabled);
                        crate::anchors::record_visible(ui.ctx(), ui.clip_rect(),
                            format!("transcript.card.{}.{id}", r.request_id),
                            crate::anchors::Anchor { visual: response.rect, hit: enabled.then_some(response.rect), text: None });
                        response.clicked()
                    };
                    let enabled = eligible && !v.state.hub.reconnecting;
                    let stops = requests::dismissal_stop_turn(r, &item.turn_id);
                    if enabled && v.ui.question_dismiss_confirm.as_ref().is_some_and(|(k, id, turn)|
                        k == key && id == &r.request_id && turn.as_ref() == stops) {
                        ui.label(requests::dismissal_confirmation(r));
                        ui.horizontal_wrapped(|ui| {
                            let label = if stops.is_some() { requests::DISMISS_AND_STOP } else { requests::DISMISS_QUESTION };
                            if button(ui, "dismissConfirm", label, Primary, true) {
                                actions.push(Action::DismissQuestionConfirm {
                                    viewing: viewing.clone(), key: key.clone(), request: r.request_id.clone(),
                                    stop_turn_id: stops.cloned(),
                                });
                            }
                            if button(ui, "dismissCancel", "Cancel", Quiet, true) {
                                actions.push(Action::DismissQuestionCancel(key.clone(), r.request_id.clone()));
                            }
                        });
                    } else {
                        if button(ui, "dismiss", requests::DISMISS_QUESTION, Quiet, enabled) {
                            actions.push(Action::DismissQuestionAsk(key.clone(), r.request_id.clone()));
                        }
                        if !eligible {
                            ui.label(widgets::secondary(requests::DISMISS_UNAVAILABLE, &p));
                        }
                    }
                }
            }
            CardState::Submitted { summary } => {
                header_line(ui, &p, requests::SUBMITTED_TITLE, None);
                if let RequestBody::Dialog(d) = &r.body {
                    ui.label(egui::RichText::new(&d.title).font(theme::bold(size::UI)));
                }
                ui.label(format!("You chose: {summary}"));
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = space::S;
                    widgets::mark(ui, &p, Mark::Running, row::SLOT);
                    role_label(ui, requests::SUBMITTED_DETAIL, text::CAPTION, p.text2);
                });
            }
            CardState::Confirmed { summary, when } => {
                header_line(ui, &p, requests::CONFIRMED_TITLE, Some(Mark::Done));
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(requests::CONFIRMED_BY_YOU).font(theme::bold(size::UI)));
                    ui.label(format!("· {summary}"));
                    if let Some(w) = when {
                        ui.label(widgets::secondary(format!("· {w}"), &p));
                    }
                });
            }
            CardState::ResolvedElsewhere { text } => {
                header_line(ui, &p, requests::ELSEWHERE_TITLE, None);
                ui.label(text);
            }
            CardState::Expired => {
                header_line(ui, &p, requests::EXPIRED_TITLE, Some(Mark::Failed));
                match &r.body {
                    RequestBody::Dialog(d) => ui.label(format!("{} · withdrawn by {}.", d.title, d.source.name)),
                    _ => ui.label(requests::EXPIRED_DETAIL),
                };
            }
            CardState::OutcomeUnknown => {
                ui.horizontal(|ui| {
                    widgets::icon(ui, hird_core::design::row::SLOT, |pa, c, d| { crate::ux::glyph(pa, c, d, hird_core::design::icon::QUESTION, p.text2); });
                    ui.label(egui::RichText::new(requests::UNKNOWN_TITLE).font(crate::ux::font(hird_core::design::text::ROW_TITLE)));
                });
                ui.label(requests::UNKNOWN_DETAIL);
                ui.add_space(4.0);
                let focus = ui.scope_id().with(("check-latest", &r.request_id));
                let latest = crate::ux::button_with_id(ui, &p, &crate::ux::ButtonText { variant: Quiet, label: requests::UNKNOWN_CHECK, hint: None }, true, Some(focus));
                crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.card.{}.latest", r.request_id), crate::anchors::Anchor { visual: latest.rect, hit: Some(latest.rect), text: None });
                if latest.clicked() {
                    actions.push(Action::CheckLatest(key.clone()));
                }
                ui.label(widgets::secondary(requests::UNKNOWN_NO_RETRY, &p));
            }
            CardState::Other(s) => {
                header_line(ui, &p, s, None);
            }
            // Drawn as a line above, never as a card.
            CardState::Automatic { .. } | CardState::Dismissed => {}
        }
    });
    let rect = egui::Rect::from_min_max(top, egui::pos2(ui.max_rect().right(), ui.min_rect().bottom()));
    crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.card.{}", r.request_id), crate::anchors::Anchor { visual: rect, hit: None, text: None });
    if r.state == hird_protocol::RequestState::Pending && ui.is_rect_visible(rect) {
        v.ui.visible_requests.push(hird_protocol::attach::RequestLocation {
            target: key.target.clone(), thread_id: key.thread.clone(), request_id: r.request_id.clone(),
        });
    }
}

/// A tool approval `hirdd` gave because the thread's mode never asks (P342): one quiet line
/// that opens to the harness's reason and the full input.
fn automatic(ui: &mut egui::Ui, v: &mut View<'_>, item: &hird_protocol::Item, text: &str, detail: &str) {
    let p = v.p;
    let id = egui::Id::unique(("auto-approval", item.id.as_str()));
    let open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    if detail.is_empty() {
        ui.label(widgets::secondary(text, &p));
        return;
    }
    if widgets::disclosure_row(ui, &p, text, open, id) {
        ui.data_mut(|d| d.insert_temp(id, !open));
    }
    if open {
        ui.indent(id, |ui| {
            for line in detail.lines() {
                ui.label(egui::RichText::new(line).font(theme::mono(size::MONO)).color(p.text2));
            }
        });
    }
}

fn header_line(ui: &mut egui::Ui, p: &crate::theme::Palette, text: &str, mark: Option<Mark>) {
    ui.horizontal_wrapped(|ui| {
        if let Some(m) = mark {
            widgets::mark(ui, p, m, 16.0);
        }
        ui.label(egui::RichText::new(text).font(crate::ux::font(hird_core::design::text::ROW_TITLE)));
    });
}

/// An approval's command on a code surface (radius 6, 8 x 12): always visible up to 3 lines,
/// wrapping rather than clipping; a longer one shows 3 lines and `Show all N lines`, and
/// `Copy` at its top right. A destructive warning above it (the glyph in the attention colour,
/// the words in primary text), the model's explanation under it.
fn command_details(ui: &mut egui::Ui, v: &View<'_>, approval: &hird_protocol::ApprovalRequest, id: &str, project: Option<&str>) {
    use hird_core::design::{control, icon, radius, row, space, text};
    let p = v.p;
    if let Some(command) = &approval.command {
        if let Some(warning) = requests::command_warning(command, approval.cwd.as_ref().map(|p| p.as_str()), project) {
            // One caption line, 16 high: a row takes its height from interact_size.
            let interact = ui.spacing().interact_size.y;
            ui.spacing_mut().interact_size.y = text::CAPTION.line;
            ui.horizontal(|ui| {
                ui.spacing_mut().interact_size.y = interact;
                ui.spacing_mut().item_spacing.x = space::XS;
                let (slot, _) = ui.allocate_exact_size(egui::Vec2::splat(row::SLOT), egui::Sense::hover());
                crate::ux::glyph(ui.painter(), slot.center(), text::CAPTION.size, icon::WARNING, p.needs);
                ui.label(egui::RichText::new(warning).font(theme::ui(text::CAPTION.size)).color(p.text));
            });
            ui.spacing_mut().interact_size.y = interact;
        }
        // 8 above the command surface (the card's 4 between lines, and 4 more).
        ui.add_space(space::XS);
        let fold = requests::approval_command_fold(command);
        let toggle = egui::Id::unique(("approval-command", id));
        let open = ui.data(|d| d.get_temp::<bool>(toggle)).unwrap_or(false);
        let shown = fold.as_ref().filter(|_| !open).map_or(command, |(preview, _, _)| preview).clone();
        #[allow(clippy::cast_possible_truncation, reason = "tokens")]
        let margin = egui::Margin { left: space::M as i8, right: (space::M + crate::markdown::copy_width(ui) + space::S) as i8, top: space::S as i8, bottom: space::S as i8 };
        let fr = egui::Frame::NONE.fill(p.code_bg).corner_radius(radius::CONTROL).inner_margin(margin).show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Mono 13 on 20 lines: 8 + 20 + 8 for a one-line command.
            let job = egui::text::LayoutJob::single_section(shown, egui::TextFormat { font_id: theme::mono(text::MONO.size), color: p.text, line_height: Some(text::MONO.line), ..Default::default() });
            // Show all sits right under the third line, inside the plate's 8.
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add(egui::Label::new(job).wrap());
            if let Some((_, all, fewer)) = &fold {
                let label = if open { (*fewer).to_owned() } else { all.clone() };
                let b = crate::ux::ButtonText { variant: hird_core::design::sheet::ButtonVariant::Quiet, label: &label, hint: None };
                let size = egui::vec2(crate::ux::button_size(ui, &b).x, control::HEIGHT_SMALL);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    let (_, r) = ui.allocate_space(size);
                    let resp = ux::interact(ui, r, ui.scope_id().with(("approval-command-lines", id)), egui::Sense::click());
                    let st = crate::ux::interaction(&resp);
                    if st.hovered || st.pressed {
                        ui.painter().rect_filled(r, radius::CONTROL, if st.pressed { p.pressed } else { p.hover });
                    }
                    let g = ui.fonts_mut(|f| f.layout_no_wrap(label.clone(), theme::ui(text::CAPTION.size), p.text2));
                    ui.painter().galley(egui::pos2(r.center().x - g.size().x / 2.0, r.center().y - g.size().y / 2.0), g, p.text2);
                    if st.focused {
                        crate::ux::focus_ring(ui.painter(), r, p.focus);
                    }
                    let anchor = format!("transcript.card.{id}.command.fold");
                    ux_side::record_visible(ui, anchor, ux::Painted::same(r));
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
                    if resp.clicked() {
                        ui.data_mut(|d| d.insert_temp(toggle, !open));
                    }
                });
            }
        });
        crate::markdown::copy_button(ui, &p, fr.response.rect, command, egui::Id::unique(("approval-copy", id)));
    }
    if let Some(explanation) = &approval.command_explanation {
        // 4 under the surface, its label on a caption 16 line and right under it the
        // explanation on UI 20 lines.
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            role_label(ui, requests::EXPLANATION_LABEL, text::CAPTION, p.text2);
            role_label(ui, explanation, text::UI, p.text);
        });
    }
}

/// Text in a type role on that role's lines, wrapped to the width.
pub(crate) fn role_label(ui: &mut egui::Ui, text: &str, role: hird_core::design::Type, color: egui::Color32) -> egui::Response {
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), egui::TextFormat { font_id: crate::ux::font(role), color, line_height: Some(role.line), ..Default::default() });
    job.wrap.max_width = ui.available_width();
    ui.add(egui::Label::new(job).wrap())
}

fn body_summary(ui: &mut egui::Ui, v: &View<'_>, r: &RequestItem, perm: Option<&permission::PermissionRequest>) {
    let p = v.p;
    match (&r.body, perm) {
        (_, Some(pr)) => {
            for a in &pr.actions {
                ui.label(a);
            }
        }
        (RequestBody::Approval(a), _) => {
            command_details(ui, v, a, r.request_id.as_str(), None);
        }
        (RequestBody::Question(q), _) => {
            for qq in &q.questions {
                ui.label(&qq.text);
            }
        }
        (RequestBody::BrowserPermission(b), _) => {
            ui.label(format!("{} · {}\n{}", b.browser, b.profile, b.summary));
        }
        (RequestBody::DashboardAccess(d), _) => {
            ui.label(requests::dashboard_access_text(d, false));
        }
        _ => {
            ui.label(widgets::secondary("A request", &p));
        }
    }
}

fn approval_buttons(
    ui: &mut egui::Ui,
    v: &mut View<'_>,
    viewing: &ThreadKey,
    key: &ThreadKey,
    r: &RequestItem,
    decisions: &[hird_protocol::ApprovalDecision],
    item: &hird_protocol::Item,
    helper: bool,
    actions: &mut Vec<Action>,
) {
    let p = v.p;
    let keys = decision_keys(decisions);
    let mut card_focused = false;
    let buttons: Vec<_> = decisions.iter().zip(&keys).map(|(decision, hint)| {
        let mut button = GroupButton::new(if *hint == Some("Enter") { Primary } else { Quiet }, &decision.label, *hint);
        button.id = Some(ui.scope_id().with(("approval", &r.request_id, &decision.id)));
        button
    }).collect();
    let pair = keys.iter().position(|key| *key == Some("Enter"))
        .zip(keys.iter().position(|key| *key == Some("Esc")));
    let group = ux::action_group(ui, &p, &buttons, pair, helper.then_some(requests::CHOOSE_EXPLANATION));
    if v.ui.focus_card.as_ref() == Some(&item.id) && focus_actions(ui, &group.decisions) {
        v.ui.focus_card = None;
    }
    for (i, resp) in &group.decisions {
        let d = &decisions[*i];
        crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.card.{}.approval:{}", r.request_id, d.id), crate::anchors::Anchor { visual: resp.rect, hit: Some(resp.rect), text: None });
        card_focused |= resp.has_focus() && ux::fully_visible(resp);
        if resp.has_focus() {
            ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, egui::EventFilter { escape: true, ..Default::default() }));
            v.ui.card_focus = Some(item.id.clone());
        }
    }
    if let Some(choose) = group.helper {
        crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.card.{}.chooseExplanation", r.request_id), crate::anchors::Anchor { visual: choose.rect, hit: Some(choose.rect), text: Some(small_text(ui, choose.rect, requests::CHOOSE_EXPLANATION)) });
        if choose.clicked() {
            actions.push(Action::SettingsPage(hird_core::settings::Page::Approvals));
        }
    }
    // Esc denies only while this card has focus; Enter acts on the focused button (the first
    // allow, by default). Neither ever reaches the composer.
    let esc = card_focused && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    for (i, resp) in group.decisions {
        let d = &decisions[i];
        let pressed = resp.clicked() || (esc && keys[i] == Some("Esc"));
        if pressed {
            let verb = match d.kind {
                DecisionKind::Deny | DecisionKind::Abort => "Denied",
                _ => "Allowed",
            };
            actions.push(Action::Respond { viewing: viewing.clone(),
                key: key.clone(),
                request: r.request_id.clone(),
                response: RequestResponse::Approval(ApprovalAnswer { decision: d.id.clone(), reason: None }),
                summary: format!("{} ({verb})", d.label),
            });
        }
    }
}

fn question_body(
    ui: &mut egui::Ui,
    v: &mut View<'_>,
    viewing: &ThreadKey,
    key: &ThreadKey,
    r: &RequestItem,
    q: &hird_protocol::QuestionRequest,
    item: &hird_protocol::Item,
    actions: &mut Vec<Action>,
) {
    use hird_core::design::{space, text};

    let p = v.p;
    let draft = v.ui.questions.entry((key.clone(), r.request_id.clone())).or_default();
    let mut other_focus = None;
    let mut answers = std::collections::BTreeMap::new();
    for question in &q.questions {
        let label = question.header.as_deref().unwrap_or(&question.text);
        if let Some(h) = &question.header {
            role_label(ui, h, text::CAPTION, p.text2);
        }
        role_label(ui, &question.text, text::UI, p.text);
        let selected = draft.selected.entry(question.id.clone()).or_default();
        let prefix = format!("transcript.card.{}.question.{}", r.request_id, question.id);
        let id = ui.scope_id().with(&prefix);
        if !question.options.is_empty() {
            question_choices(ui, &p, question, id, &prefix, selected);
        }
        let other = if question.allow_other || question.options.is_empty() {
            let input_id = id.with("other");
            let other = draft.other.entry(question.id.clone()).or_default();
            let placeholder = if question.options.is_empty() { requests::QUESTION_TEXT_PLACEHOLDER } else { requests::QUESTION_OTHER_PLACEHOLDER };
            let (response, rect) = crate::ux_dialog::question_answer(ui, &p, input_id, other, placeholder, question.secret);
            ui.ctx().accesskit_node_builder(response.id, |node| node.set_label(label));
            crate::ux_side::record_visible(ui, format!("{prefix}.other"), crate::anchors::Anchor { visual: rect, hit: Some(rect), text: None });
            other_focus.get_or_insert(input_id);
            (!other.trim().is_empty()).then(|| other.clone())
        } else {
            None
        };
        let selected = question.options.iter().filter(|option| selected.contains(&option.label)).map(|option| option.label.clone()).collect();
        answers.insert(question.id.clone(), QuestionAnswer { selected, other, redacted: false });
        ui.add_space(space::XS);
    }
    let answers = QuestionAnswers { answers };
    let reason = requests::question_blocked(q, &answers);
    let send_id = ui.scope_id().with(("send-answers", &r.request_id));
    let mut send = GroupButton::new(Primary, requests::QUESTION_SUBMIT, Some("Enter"));
    send.enabled = reason.is_none();
    send.id = Some(send_id);
    let mut buttons = vec![send];
    if other_focus.is_some() {
        let mut words = GroupButton::new(Quiet, requests::QUESTION_OTHER, None);
        words.id = Some(ui.scope_id().with(("answer-in-own-words", &r.request_id)));
        buttons.push(words);
    }
    for (i, resp) in ux::action_group(ui, &p, &buttons, None, None).decisions {
        let part = if i == 0 { "submit" } else { "ownWords" };
        crate::ux_side::record_visible(ui, format!("transcript.card.{}.question.{part}", r.request_id), crate::anchors::Anchor {
            visual: resp.rect, hit: buttons[i].enabled.then_some(resp.rect), text: None,
        });
        if i == 0 {
            if let Some(reason) = &reason {
                ui.ctx().accesskit_node_builder(resp.id, |node| node.set_description(reason));
            }
            if v.ui.focus_card.as_ref() == Some(&item.id) {
                if send.enabled {
                    resp.request_focus();
                } else if let Some(first) = q.questions.first() {
                    let prefix = format!("transcript.card.{}.question.{}", r.request_id, first.id);
                    let id = ui.scope_id().with(prefix);
                    let first_control = if first.options.is_empty() { id.with("other") } else if first.multi_select { id.with(("option", 0)) } else { id };
                    ui.memory_mut(|mem| mem.request_focus(first_control));
                }
                v.ui.focus_card = None;
            }
            if resp.clicked() && send.enabled {
                let response = RequestResponse::Question(answers.clone());
                let summary = requests::answer_summary(&r.body, &response);
                actions.push(Action::Respond { viewing: viewing.clone(), key: key.clone(), request: r.request_id.clone(), response, summary });
            }
        } else if resp.clicked() && let Some(input) = other_focus {
            ui.memory_mut(|mem| mem.request_focus(input));
        }
    }
    if let Some(reason) = reason {
        role_label(ui, &reason, text::CAPTION, p.text2);
    }
}

fn question_choices(
    ui: &mut egui::Ui, p: &crate::theme::Palette, question: &hird_protocol::Question,
    id: egui::Id, anchor: &str, selected: &mut std::collections::BTreeSet<String>,
) {
    use egui::{Key, Modifiers, Sense};
    let focused = !question.multi_select && ui.memory(|m| m.has_focus(id));
    let chosen = question.options.iter().position(|o| selected.contains(&o.label));
    let cursor_id = id.with("cursor");
    let count = question.options.len();
    let mut cursor = ui.data(|d| d.get_temp::<usize>(cursor_id)).or(chosen).unwrap_or(0).min(count - 1);
    let mut activate = false;
    if focused {
        ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter {
            vertical_arrows: true, ..Default::default()
        }));
        ui.input_mut(|input| {
            let mut take = |key| input.consume_key(Modifiers::NONE, key);
            if take(Key::ArrowUp) {
                cursor = cursor.saturating_sub(1);
            } else if take(Key::ArrowDown) {
                cursor = (cursor + 1).min(count - 1);
            } else if take(Key::Home) {
                cursor = 0;
            } else if take(Key::End) {
                cursor = count - 1;
            }
            activate = take(Key::Enter) || take(Key::Space);
        });
    }
    let mut picked = None;
    let group = ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (i, option) in question.options.iter().enumerate() {
            let row_id = id.with(("option", i));
            let marked = selected.contains(&option.label);
            let sense = if question.multi_select { Sense::click() } else { Sense::CLICK };
            let current = focused && i == cursor;
            let active = current && crate::ux_side::last_input_was_key(ui.ctx());
            let (r, text) = crate::dialog_ui::choice_row(ui, p, row_id, &option.label, option.description.as_deref(), marked, true, question.multi_select, active, sense);
            crate::ux_side::record_visible(ui, format!("{anchor}.option.{i}"), crate::anchors::Anchor { visual: r.rect, hit: Some(r.rect), text: Some(text) });
            let active_visible = current && if active || activate {
                ux::reveal_focus(ui, id, r.rect)
            } else {
                ux::fully_visible(&r)
            };
            if r.clicked() || activate && active_visible {
                picked = Some(i);
            }
        }
    });
    if !question.multi_select {
        ui.interact(group.response.rect, id, Sense::focusable_noninteractive());
        ui.ctx().accesskit_node_builder(id, |node| {
            node.set_role(egui::accesskit::Role::RadioGroup);
            node.set_label(&question.text);
            node.set_active_descendant(id.with(("option", cursor)).accesskit_id());
        });
        if picked.is_some() && !focused {
            ui.memory_mut(|mem| mem.request_focus(id));
        }
    }
    if let Some(i) = picked {
        let label = &question.options[i].label;
        cursor = i;
        if question.multi_select {
            if !selected.remove(label) {
                selected.insert(label.clone());
            }
        } else {
            selected.clear();
            selected.insert(label.clone());
        }
    }
    ui.data_mut(|d| d.insert_temp(cursor_id, cursor));
}

/// Focus a card's first action once the action group has been scrolled clear of the clip.
fn focus_actions(ui: &egui::Ui, buttons: &[(usize, egui::Response)]) -> bool {
    let Some((_, first)) = buttons.first() else { return true };
    let clip = ui.clip_rect();
    let bounds = buttons.iter().fold(first.rect, |rect, (_, button)| rect.union(button.rect));
    let target = if bounds.height() <= clip.height() { bounds } else { first.rect };
    if clip.expand(0.5).contains_rect(target) || target.height() > clip.height() {
        first.request_focus();
        true
    } else {
        crate::thread::reveal_control(ui, target.expand2(egui::vec2(0.0, hird_core::design::space::XS)));
        false
    }
}

fn permission_body(
    ui: &mut egui::Ui,
    v: &mut View<'_>,
    viewing: &ThreadKey,
    key: &ThreadKey,
    r: &RequestItem,
    pr: &permission::PermissionRequest,
    item: &hird_protocol::Item,
    actions: &mut Vec<Action>,
) {
    let p = v.p;
    ui.label(widgets::secondary("It will:", &p));
    for a in &pr.actions {
        ui.label(a);
    }
    ui.add_space(8.0);
    ui.label(egui::RichText::new("Budget for this orchestration").font(theme::bold(size::UI)));
    let b = v.ui.budgets.entry((key.clone(), r.request_id.clone())).or_insert(pr.budget);
    permission_budget_fields(ui, &p, &r.request_id, b);
    ui.label(widgets::secondary("When a budget runs out, work pauses and asks you. Nothing is cancelled.", &p));
    let budget = *b;
    let choice = clone_fields(ui, v, key, r, pr, actions);
    let blocked = permission::allow_blocked(pr, &choice);
    if let Some(why) = blocked {
        ui.label(widgets::secondary(why, &p));
    }
    ui.add_space(8.0);
    let mut decision = None;
    let mut focused = false;
    let decisions = [PermissionDecision::Allow, PermissionDecision::Deny, PermissionDecision::AlwaysAllow];
    let mut buttons = [
        GroupButton::new(Primary, "Allow", Some("Enter")),
        GroupButton::new(Quiet, "Deny", Some("Esc")),
        GroupButton::new(Quiet, "Always allow in this chat", None),
    ];
    // Allowing waits for what the clone still needs (a projects folder, another folder name).
    if blocked.is_some() {
        buttons[0].enabled = false;
        buttons[2].enabled = false;
    }
    let group = ux::action_group(ui, &p, &buttons, Some((0, 1)), None);
    if v.ui.focus_card.as_ref() == Some(&item.id) && focus_actions(ui, &group.decisions) {
        v.ui.focus_card = None;
    }
    for (index, button) in group.decisions {
        let id = ["allow", "deny", "always"][index];
        crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.card.{}.permission:{id}", r.request_id),
            crate::anchors::Anchor { visual: button.rect, hit: Some(button.rect), text: None });
        if button.has_focus() {
            focused = ux::fully_visible(&button);
            ui.memory_mut(|m| m.set_focus_lock_filter(button.id, egui::EventFilter { escape: true, ..Default::default() }));
        }
        if button.clicked() {
            decision = Some(decisions[index]);
        }
    }
    if focused && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        decision = Some(PermissionDecision::Deny);
    }
    if blocked.is_some() && decision.is_some_and(|d| d != PermissionDecision::Deny) {
        decision = None;
    }
    if let Some(d) = decision {
        let response = permission::response_with(d, budget, &choice);
        v.ui.clone_choices.remove(&(key.clone(), r.request_id.clone()));
        let summary = permission::summary(&response).unwrap_or_default();
        if d == PermissionDecision::AlwaysAllow {
            actions.push(Action::SetAgents(key.clone(), hird_core::state::AgentsPolicy::Allow));
        }
        actions.push(Action::Respond { viewing: viewing.clone(), key: key.clone(), request: r.request_id.clone(), response, summary });
    }
}

/// The clone part of a permission prompt (cross-machine-projects): what is cloned where, the
/// projects folder when the machine has none (Browse… opens that machine's folder picker),
/// another folder name when the folder is taken, and the toggle **Allow cloning this project
/// onto other machines**. Returns the choice as it stands.
fn clone_fields(
    ui: &mut egui::Ui,
    v: &mut View<'_>,
    key: &ThreadKey,
    r: &RequestItem,
    pr: &permission::PermissionRequest,
    actions: &mut Vec<Action>,
) -> permission::CloneChoice {
    let p = v.p;
    let id = (key.clone(), r.request_id.clone());
    let mut choice = v.ui.clone_choices.get(&id).cloned().unwrap_or_else(|| permission::CloneChoice::initial(pr));
    if let Some(ask) = &pr.clone {
        ui.add_space(8.0);
        ui.label(egui::RichText::new("Clone").font(theme::bold(size::UI)));
        ui.label(permission::clone_line(ask, &choice));
        if ask.ask_folder {
            ui.label(widgets::secondary(format!("{0} has no projects folder yet. The folder you choose becomes {0}'s projects folder; later clones there do not ask for it.", ask.target_name), &p));
            ui.horizontal(|ui| {
                let field = egui::TextEdit::singleline(&mut choice.projects_folder).hint_text("~/src").id(egui::Id::unique(("permission.projectsFolder", &r.request_id)));
                ui.add_sized([(ui.available_width() - 96.0).max(120.0), hird_core::design::control::HEIGHT], field);
                let browse = crate::ux::small_button(ui, &p, "Browse…");
                crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.card.{}.permission:browse", r.request_id),
                    crate::anchors::Anchor { visual: browse.rect, hit: Some(browse.rect), text: None });
                if browse.clicked() {
                    actions.push(Action::PickCloneFolder(key.clone(), r.request_id.clone(), ask.target.clone(), choice.projects_folder.clone()));
                }
            });
        }
        if let Some(conflict) = &ask.conflict {
            ui.label(widgets::secondary(format!("{conflict} on {} holds something else. Clone into another folder:", ask.target_name), &p));
            let field = egui::TextEdit::singleline(&mut choice.folder_name).id(egui::Id::unique(("permission.folderName", &r.request_id)));
            ui.add_sized([ui.available_width().min(320.0), hird_core::design::control::HEIGHT], field);
        }
    }
    if pr.offer_clone {
        ui.add_space(4.0);
        let toggle = ui.checkbox(&mut choice.allow_clone, permission::ALLOW_CLONE);
        crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.card.{}.permission:allowClone", r.request_id),
            crate::anchors::Anchor { visual: toggle.rect, hit: Some(toggle.rect), text: None });
    }
    v.ui.clone_choices.insert(id, choice.clone());
    choice
}

/// A schedule an agent proposes (P627): the *when*, the project and worktree, the mode, and
/// the whole prompt, with **Save schedule**, **Edit…** and **Dismiss**. Nothing runs until
/// the user saves it.
fn proposal_body(
    ui: &mut egui::Ui,
    v: &mut View<'_>,
    viewing: &ThreadKey,
    key: &ThreadKey,
    r: &RequestItem,
    item: &hird_protocol::Item,
    actions: &mut Vec<Action>,
) {
    use hird_core::schedules as sched;
    let p = v.p;
    let Some(view) = sched::proposal_view(v.state, key, &r.body) else { return };
    ui.label(egui::RichText::new(&view.name).font(theme::bold(size::UI)));
    ui.label(widgets::secondary(format!("{} · {} · {}", view.place, view.mode, view.runs), &p));
    if !view.zone.is_empty() {
        ui.label(widgets::secondary(format!("Times in {}", view.zone), &p));
    }
    ui.add_space(4.0);
    egui::Frame::NONE.fill(p.faint).corner_radius(hird_core::design::radius::CONTROL).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(egui::RichText::new(&view.prompt).font(theme::ui(size::UI)));
    });
    ui.label(widgets::secondary("Nothing runs until you save it. Each run sends this prompt as your own message.", &p));
    ui.add_space(8.0);
    let buttons = [
        GroupButton::new(Primary, sched::SAVE_PROPOSAL, None),
        GroupButton::new(Quiet, sched::EDIT_PROPOSAL, None),
        GroupButton::new(Quiet, sched::DISMISS_PROPOSAL, None),
    ];
    let group = ux::action_group(ui, &p, &buttons, Some((0, 2)), None);
    if v.ui.focus_card.as_ref() == Some(&item.id) && focus_actions(ui, &group.decisions) {
        v.ui.focus_card = None;
    }
    for (index, button) in group.decisions {
        let id = ["save", "edit", "dismiss"][index];
        crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.card.{}.proposal:{id}", r.request_id),
            crate::anchors::Anchor { visual: button.rect, hit: Some(button.rect), text: None });
        if !button.clicked() {
            continue;
        }
        match index {
            1 => actions.push(Action::EditProposal(key.clone(), r.request_id.clone())),
            _ => {
                let response = sched::proposal_response(index == 0, None);
                let summary = sched::proposal_summary(&response).unwrap_or_default().to_owned();
                actions.push(Action::Respond { viewing: viewing.clone(), key: key.clone(), request: r.request_id.clone(), response, summary });
            }
        }
    }
}

/// An agent asks to use a browser profile on its machine (P680): Allow or Deny, nothing else.
/// A request answered with **Allow** or **Deny** (a browser permission, dashboard access).
#[allow(clippy::too_many_arguments)]
fn allow_deny_body(
    ui: &mut egui::Ui,
    v: &mut View<'_>,
    viewing: &ThreadKey,
    key: &ThreadKey,
    r: &RequestItem,
    text: &str,
    anchor: &str,
    item: &hird_protocol::Item,
    actions: &mut Vec<Action>,
    answer: impl FnOnce(bool) -> hird_protocol::RequestResponse,
) {
    let p = v.p;
    ui.label(text);
    ui.add_space(8.0);
    let buttons = [GroupButton::new(Primary, "Allow", Some("Enter")), GroupButton::new(Quiet, "Deny", Some("Esc"))];
    let group = ux::action_group(ui, &p, &buttons, Some((0, 1)), None);
    if v.ui.focus_card.as_ref() == Some(&item.id) && focus_actions(ui, &group.decisions) {
        v.ui.focus_card = None;
    }
    let mut allow = None;
    let mut focused = false;
    for (index, button) in group.decisions {
        let id = ["allow", "deny"][index];
        crate::anchors::record_visible(ui.ctx(), ui.clip_rect(), format!("transcript.card.{}.{anchor}:{id}", r.request_id),
            crate::anchors::Anchor { visual: button.rect, hit: Some(button.rect), text: None });
        if button.has_focus() {
            focused = ux::fully_visible(&button);
            ui.memory_mut(|m| m.set_focus_lock_filter(button.id, egui::EventFilter { escape: true, ..Default::default() }));
        }
        if button.clicked() {
            allow = Some(index == 0);
        }
    }
    if focused && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        allow = Some(false);
    }
    if let Some(allow) = allow {
        let response = answer(allow);
        let summary = if allow { "Allowed" } else { "Denied" }.to_owned();
        actions.push(Action::Respond { viewing: viewing.clone(), key: key.clone(), request: r.request_id.clone(), response, summary });
    }
}

fn permission_budget_fields(ui: &mut egui::Ui, p: &crate::theme::Palette, request: &hird_protocol::RequestId, b: &mut permission::BudgetFields) {
    use hird_core::design::{space, text};
    let fields = [
        ("turns", permission::AGENT_TURNS, &mut b.agent_turns, 1),
        ("hours", permission::HOURS, &mut b.hours, 0),
    ];
    let width = ui.available_width();
    let per_field = (width - space::S) / 2.0;
    let sizes = fields.each_ref().map(|(_, label, _, _)| ux_side::width(ui, label, ux::font(text::CAPTION)));
    let share = if sizes.into_iter().all(|size| size <= per_field) { per_field } else { width };
    if share < width {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = space::S;
            for (id, label, value, min) in fields {
                permission_budget_field(ui, p, request, id, label, value, min, share);
            }
        });
    } else {
        for (id, label, value, min) in fields {
            permission_budget_field(ui, p, request, id, label, value, min, share);
        }
    }
}

#[allow(clippy::too_many_arguments, reason = "a labelled numeric field with shared dimensions")]
fn permission_budget_field(ui: &mut egui::Ui, p: &crate::theme::Palette, request: &hird_protocol::RequestId, id: &str, label: &str, value: &mut u32, min: u32, share: f32) {
    use hird_core::design::{control, radius, space, text};
    ui.allocate_ui_with_layout(egui::vec2(share, control::HEIGHT), egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.set_width(share);
        ui.spacing_mut().item_spacing.y = space::LABEL_GAP;
        let name = role_label(ui, label, text::CAPTION, p.text2);
        let response = ui.scope(|ui| {
            let visuals = &mut ui.visuals_mut().widgets;
            for (widget, fill) in [(&mut visuals.inactive, p.faint), (&mut visuals.hovered, p.hover), (&mut visuals.active, p.faint)] {
                widget.weak_bg_fill = fill;
                widget.bg_fill = fill;
                widget.bg_stroke = egui::Stroke::NONE;
                widget.fg_stroke.color = p.text;
                widget.corner_radius = radius::CONTROL.into();
            }
            ui.add_sized(egui::vec2(share, control::HEIGHT), egui::DragValue::new(value).range(min..=10_000))
        }).inner.labelled_by(name.id);
        let response = ux::scroll_control(ui, response);
        if response.has_focus() && ux::fully_visible(&response) {
            ux::focus_ring(ui.painter(), response.rect, p.focus);
        }
        crate::ux_side::record_visible(ui, format!("transcript.card.{request}.budget.{id}"), crate::anchors::Anchor {
            visual: response.rect, hit: Some(response.rect), text: None,
        });
    });
}

/// An external dialog in a thread (P418): its layout, its buttons, and Dismiss. A press that
/// passes validation answers once; Dismiss tells the integrator the user cancelled.
fn dialog_body(
    ui: &mut egui::Ui,
    v: &mut View<'_>,
    viewing: &ThreadKey,
    key: &ThreadKey,
    r: &RequestItem,
    d: &hird_protocol::DialogRequest,
    actions: &mut Vec<Action>,
) {
    let p = v.p;
    let draft_key = (key.target.clone(), key.thread.clone(), r.request_id.clone());
    let draft = v.ui.dialog_drafts.entry(draft_key).or_insert_with(|| hird_core::dialogs::DialogDraft::new(&d.layout));
    let mut answer = None;
    hird_core::dialogs::sync_files(draft, &d.layout, v.state, &key.target, &r.request_id);
    let (button, file_action) = crate::dialog_ui::layout(ui, &p, d, draft, r.request_id.as_str());
    if let Some((id, pick)) = file_action {
        actions.push(Action::DialogFile((key.target.clone(), r.request_id.clone(), id), pick));
    }
    if let Some(button) = button {
        answer = crate::dialog_ui::press(d, draft, &button);
    }
    ui.add_space(6.0);
    if widgets::link(ui, &p, "Dismiss", theme::ui(size::UI)).on_hover_text(format!("{} is told you cancelled", d.source.name)).clicked() {
        answer = Some(hird_core::dialogs::cancel());
    }
    if let Some(a) = answer {
        let summary = hird_core::dialogs::summary(d, &a);
        actions.push(Action::Respond { viewing: viewing.clone(), key: key.clone(), request: r.request_id.clone(), response: hird_core::dialogs::response(a), summary });
    }
}

/// A card's button: the primary (filled) or a quiet one, the `ux` painter (32 high, key hint as
/// caption text, Enter as the return glyph).
fn card_button(ui: &mut egui::Ui, p: &crate::theme::Palette, primary: bool, label: &str, hint: Option<&str>) -> egui::Response {
    let variant = if primary { hird_core::design::sheet::ButtonVariant::Primary } else { hird_core::design::sheet::ButtonVariant::Quiet };
    crate::ux::button(ui, p, &crate::ux::ButtonText { variant, label, hint }, true)
}

/// The ink box of a small button's label (caption, 8 inside its left edge, centred).
fn small_text(ui: &egui::Ui, button: egui::Rect, label: &str) -> egui::Rect {
    let g = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), crate::ux::font(hird_core::design::text::CAPTION), egui::Color32::WHITE));
    egui::Rect::from_min_size(egui::pos2(button.left() + hird_core::design::control::PAD_X_SMALL, button.center().y - g.size().y / 2.0), g.size())
}
