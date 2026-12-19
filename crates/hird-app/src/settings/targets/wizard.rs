//! **Move to Tailscale** on the desktop (docs/design/ssh-to-tailnet-wizard.md): the wizard's
//! five steps as one page of Settings → Targets, and the card at the top of the page. The words
//! and rules come from [`hird_core::tailnet_wizard`]; this file only draws them and turns
//! presses into client calls, which never block (invariant 7). Groups are always open: no
//! chevrons or disclosure triangles.

use egui::{Id, Response, Sense, Ui, vec2};
use hird_core::design::sheet::ButtonVariant;
use hird_core::design::{control, row, space, text};
use hird_core::settings::targets_page as model;
use hird_core::tailnet_wizard::{self as wz, Act, Button, Card, CardAct, Line, RowView, StepMark, Tick, Tone};
use hird_protocol::TargetId;

use super::super::{caption_paragraph, heading, paragraph, tip};
use crate::anchors::Anchor;
use crate::app::{Action, HirdApp};
use crate::theme::Palette;
use crate::{ux, ux_side};

/// The prefix of every anchor on the wizard's page.
const BASE: &str = "settings.tailnetWizard";

fn ink(p: &Palette, tone: Tone) -> egui::Color32 {
    match tone {
        Tone::Normal => p.text,
        Tone::Good => p.mark(hird_core::attention::Mark::Done),
        Tone::Working => p.text,
        Tone::Warning => p.needs,
        Tone::Failed => p.failed,
        Tone::Muted => p.text2,
    }
}

/// A button of the wizard, laid out in `ui`: true when pressed.
fn press(ui: &mut Ui, p: &Palette, b: &Button, anchor: &str) -> bool {
    let text = ux::ButtonText { variant: if b.primary { ButtonVariant::Primary } else { ButtonVariant::Quiet }, label: &b.label, hint: None };
    let size = ux::button_size(ui, &text);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let sense = if b.enabled { Sense::click() } else { Sense::focusable_noninteractive() };
    let response = ux::interact(ui, rect, Id::unique(anchor), sense);
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Button, b.enabled, &b.label);
        info.hint_text.clone_from(&b.reason);
        info
    });
    let mut state = ux_side::state(&response, anchor);
    state.disabled |= !b.enabled;
    let painted = ux::paint_button(ui, p, rect, state, &text);
    ux_side::record_visible(ui, anchor, painted);
    if let Some(reason) = &b.reason {
        tip(ui, p, &response, anchor, reason, state.focused);
    }
    response.clicked() && b.enabled
}

/// A tick box or radio with its label: true when pressed.
fn tick(ui: &mut Ui, p: &Palette, kind: Tick, label: &str, anchor: &str) -> bool {
    let left = ui.next_widget_position().x;
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width().min(ux::checkbox_hit(ui, left, 0.0, label).width()), row::ONE), Sense::hover());
    let hit = ux::checkbox_hit(ui, line.left(), line.center().y, label);
    let (enabled, on) = match kind {
        Tick::Box(on) | Tick::Radio(on) => (true, on),
        Tick::Locked => (false, false),
    };
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let response = ux::interact(ui, hit, Id::unique(anchor), sense);
    let role = if matches!(kind, Tick::Radio(_)) { egui::Role::RadioButton } else { egui::Role::CheckBox };
    response.widget_info(|| egui::WidgetInfo::selected(role, enabled, on, label));
    let mut state = ux::interaction(&response);
    state.disabled = !enabled;
    let painted = ux::paint_checkbox(ui, p, hit, state, on, label);
    ux_side::record_visible(ui, anchor, painted);
    response.clicked() && enabled
}

/// One plain line in a colour, wrapped.
fn words(ui: &mut Ui, value: &str, font: hird_core::design::Type, color: egui::Color32) -> Response {
    ui.add(egui::Label::new(egui::RichText::new(value).font(ux::font(font)).color(color)).wrap())
}

/// A command or key line, selectable, in the code font.
fn code(ui: &mut Ui, p: &Palette, value: &str, anchor: &str) {
    let response = ui.add(egui::Label::new(egui::RichText::new(value).font(ux::mono()).color(p.text)).wrap().selectable(true));
    ux_side::record_visible(ui, anchor, Anchor { visual: response.rect, hit: None, text: Some(response.rect) });
}

/// The page, instead of the Targets list, while the wizard is open.
pub(super) fn show(ui: &mut Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(wizard) = app.client.state.tailnet.wizard.clone() else { return };
    let facts = wz::Facts::of(&app.client.state);
    let tailnet = &app.client.state.tailnet;
    let view = wz::view(&wizard, &tailnet.plan, tailnet.run.as_ref(), tailnet.run_call.as_ref(), &facts);
    let mut pressed: Vec<Act> = Vec::new();
    ui.spacing_mut().item_spacing = vec2(space::S, space::XS);
    heading(ui, &p, &view.title, text::TITLE, &format!("{BASE}.title"));
    ui.add_space(space::S);
    // The step strip: where the wizard is, in words (no arrows).
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::L;
        for (index, (label, mark)) in view.steps.iter().enumerate() {
            let color = match mark {
                StepMark::Current => p.text,
                StepMark::Done | StepMark::Ahead => p.text2,
            };
            let font = if *mark == StepMark::Current { text::ROW_TITLE } else { text::UI };
            let response = words(ui, label, font, color);
            ux_side::record_visible(ui, format!("{BASE}.step.{index}"), Anchor { visual: response.rect, hit: None, text: Some(response.rect) });
        }
    });
    ui.add_space(space::L);
    if let Some(intro) = &view.intro {
        paragraph(ui, &p, intro, text::UI);
        ui.add_space(space::M);
    }
    if let Some(problem) = &view.problem {
        line(ui, &p, problem, &format!("{BASE}.problem"), &mut pressed);
        ui.add_space(space::M);
    }
    if !view.tools.is_empty() {
        ui.horizontal(|ui| {
            for b in &view.tools {
                if press(ui, &p, b, &format!("{BASE}.tool.{}", act_id(&b.act))) {
                    pressed.push(b.act.clone());
                }
            }
        });
        ui.add_space(space::S);
    }
    for group in &view.groups {
        let anchor = format!("{BASE}.group.{}", group.key);
        heading(ui, &p, &group.heading, text::SECTION, &anchor);
        for (label, side, on) in &group.sides {
            ui.horizontal(|ui| {
                ui.add_space(space::L);
                if tick(ui, &p, Tick::Radio(*on), label, &format!("{anchor}.side.{label}")) && !on {
                    pressed.push(Act::Side(group.key.clone(), side.clone()));
                }
            });
        }
        for r in &group.rows {
            target(ui, &p, r, &mut pressed, Some(&group.key));
        }
        ui.add_space(space::L);
    }
    for r in &view.rows {
        target(ui, &p, r, &mut pressed, None);
    }
    if !view.rows.is_empty() {
        ui.add_space(space::M);
    }
    for (act, label, on) in &view.options {
        if tick(ui, &p, Tick::Box(*on), label, &format!("{BASE}.option.{}", act_id(act))) {
            pressed.push(act.clone());
        }
        if matches!(act, Act::RemoveKey(_))
            && let Some(note) = &view.option_note
        {
            ui.horizontal(|ui| {
                ui.add_space(control::CHECK + row::GAP + space::XS);
                ui.vertical(|ui| caption_paragraph(ui, &p, note));
            });
        }
    }
    if let Some((question, buttons)) = &view.question {
        ui.add_space(space::M);
        paragraph(ui, &p, question, text::UI);
        ui.horizontal(|ui| {
            for b in buttons {
                if press(ui, &p, b, &format!("{BASE}.question.{}", act_id(&b.act))) {
                    pressed.push(b.act.clone());
                }
            }
        });
    }
    // Back to SSH started from the Done page: its progress and outcome here.
    if let Some(flow) = super::tailnet_flow_view(app)
        .filter(|_| app.client.state.tailnet.op.as_ref().is_some_and(|o| o.kind == hird_core::tailnet_targets::TailnetOpKind::Revert))
    {
        ui.add_space(space::L);
        super::inline_flow(ui, app, actions, &flow, super::FlowKind::Tailnet);
    }
    ui.add_space(space::L);
    if let Some(summary) = &view.summary {
        let response = paragraph(ui, &p, summary, text::UI);
        ux_side::record_visible(ui, format!("{BASE}.summary"), Anchor { visual: response.rect, hit: None, text: Some(response.rect) });
    }
    for note in &view.notes {
        caption_paragraph(ui, &p, note);
    }
    ui.add_space(space::M);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        // Right to left: the last button (the primary) stands rightmost.
        for b in view.buttons.iter().rev() {
            if press(ui, &p, b, &format!("{BASE}.action.{}", act_id(&b.act))) {
                pressed.push(b.act.clone());
            }
        }
    });
    // No timed repaint: hub answers and run notifications wake the window (invariant 7).
    for act in pressed {
        apply(ui, app, actions, act);
    }
}

/// One target: its tick (Choose), name and state, and the lines under it.
fn target(ui: &mut Ui, p: &Palette, r: &RowView, pressed: &mut Vec<Act>, machine: Option<&str>) {
    let anchor = format!("{BASE}.row.{}", r.target);
    let width = ui.available_width();
    let state_width = (width * 0.45).max(space::XXL * 4.0);
    ui.horizontal(|ui| {
        ui.add_space(space::L);
        let name_width = (width - state_width - space::L * 2.0).max(space::XXL * 3.0);
        ui.allocate_ui(vec2(name_width, row::ONE), |ui| match r.tick {
            Some(kind) => {
                if tick(ui, p, kind, &r.label, &format!("{anchor}.tick")) {
                    pressed.push(match (kind, machine) {
                        (Tick::Radio(_), Some(m)) => Act::Pick(m.to_owned(), r.target.clone()),
                        _ => Act::Tick(r.target.clone()),
                    });
                }
            }
            None => {
                let response = words(ui, &r.label, text::ROW_TITLE, p.text);
                ux_side::record_visible(ui, format!("{anchor}.name"), Anchor { visual: response.rect, hit: None, text: Some(response.rect) });
            }
        });
        let response = words(ui, &r.state, text::UI, ink(p, r.tone));
        ux_side::record_visible(ui, format!("{anchor}.state"), Anchor { visual: response.rect, hit: None, text: Some(response.rect) });
    });
    for (index, l) in r.lines.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.add_space(space::L + control::CHECK + row::GAP + space::XS);
            ui.vertical(|ui| line(ui, p, l, &format!("{anchor}.line.{index}"), pressed));
        });
    }
    ui.add_space(space::XS);
}

/// A reason or fix: its words, its command or line, and its buttons.
fn line(ui: &mut Ui, p: &Palette, l: &Line, anchor: &str, pressed: &mut Vec<Act>) {
    let response = words(ui, &l.text, text::UI, ink(p, l.tone));
    ux_side::record_visible(ui, anchor, Anchor { visual: response.rect, hit: None, text: Some(response.rect) });
    if let Some(c) = &l.code {
        code(ui, p, c, &format!("{anchor}.code"));
    }
    if !l.buttons.is_empty() {
        ui.horizontal(|ui| {
            for b in &l.buttons {
                if press(ui, p, b, &format!("{anchor}.action.{}", act_id(&b.act))) {
                    pressed.push(b.act.clone());
                }
            }
        });
    }
}

/// A stable name for an action's anchor.
fn act_id(act: &Act) -> &'static str {
    match act {
        Act::Cancel => "cancel",
        Act::Next => "next",
        Act::Back => "back",
        Act::Move => "move",
        Act::StopAfterThis => "stopAfterThis",
        Act::Continue => "continue",
        Act::StopHere => "stopHere",
        Act::Hide => "hide",
        Act::CloseRun => "close",
        Act::CheckAgain => "checkAgain",
        Act::MoveRest => "moveRest",
        Act::SelectAllReady => "selectAllReady",
        Act::Clear => "clear",
        Act::Tick(_) => "tick",
        Act::Pick(..) => "pick",
        Act::Side(..) => "side",
        Act::MoveAnyway(_) => "moveAnyway",
        Act::KeepOnSsh(_) => "keepOnSsh",
        Act::Recheck => "recheck",
        Act::UpdateNow(_) => "updateNow",
        Act::Connect(_) => "retry",
        Act::Copy(_) => "copy",
        Act::Link(_) => "link",
        Act::RemoveKey(_) => "removeKey",
        Act::WaitIdle(_) => "waitIdle",
        Act::BackToSsh(_) => "backToSsh",
        Act::Wait(_) => "wait",
        Act::Check(_) => "check",
        Act::MoveOne(_) => "moveOne",
    }
}

/// What a press does. Every hub call goes through the client (its own op id where it changes
/// something).
fn apply(ui: &Ui, app: &mut HirdApp, actions: &mut Vec<Action>, act: Act) {
    use hird_core::tailnet_wizard::{Page, RunCallKind};
    let c = &mut app.client;
    match act {
        Act::Cancel | Act::Hide => c.tailnet_wizard_close(),
        Act::Next => {
            c.tailnet_wizard_page(Page::Review);
        }
        Act::Back => {
            c.tailnet_wizard_page(Page::Choose);
        }
        Act::Move => {
            c.tailnet_migrate();
        }
        Act::StopAfterThis | Act::StopHere => {
            c.tailnet_run(RunCallKind::Stop);
        }
        Act::Continue => {
            c.tailnet_run(RunCallKind::Continue);
        }
        Act::CloseRun => {
            c.tailnet_run(RunCallKind::Close);
        }
        Act::CheckAgain => c.tailnet_wizard_again(false),
        Act::MoveRest => c.tailnet_wizard_again(true),
        Act::SelectAllReady => c.tailnet_wizard_all(true),
        Act::Clear => c.tailnet_wizard_all(false),
        Act::Tick(id) => c.tailnet_wizard_tick(&id),
        Act::Pick(machine, id) => c.tailnet_wizard_pick(&machine, &id),
        Act::Side(machine, side) => c.tailnet_wizard_side(&machine, side),
        Act::MoveAnyway(id) => c.tailnet_wizard_anyway(&id, true),
        Act::KeepOnSsh(id) => c.tailnet_wizard_anyway(&id, false),
        Act::Recheck => {
            c.tailnet_plan();
        }
        Act::Check(id) => c.tailnet_wizard_check(&id),
        Act::MoveOne(id) => c.tailnet_wizard_move_one(&id),
        Act::UpdateNow(id) => actions.push(Action::UpdateDaemon(id)),
        Act::Connect(id) => actions.push(Action::Retry(id)),
        Act::Copy(text) => ui.ctx().copy_text(text),
        Act::Link(url) => actions.push(Action::OpenUrl(url)),
        Act::RemoveKey(on) => c.tailnet_wizard_options(Some(on), None),
        Act::WaitIdle(on) => c.tailnet_wizard_options(None, Some(on)),
        Act::Wait(id) => c.tailnet_wizard_wait(&id),
        Act::BackToSsh(id) => confirm_back_to_ssh(app, &id),
    }
    ui.ctx().request_repaint();
}

/// **Back to SSH** asks first, with the same words as the row's.
pub(super) fn confirm_back_to_ssh(app: &mut HirdApp, target: &TargetId) {
    let name = app.client.state.target_name(target).to_string();
    let view = model::back_to_ssh_action(&name);
    if let Some(confirm) = view.confirm {
        super::begin_confirmation(app, *confirm, Some(target.clone()));
    }
}

/// The card at the top of Settings → Targets (desktop): a run, or what the quiet check found.
pub(super) fn card(ui: &mut Ui, app: &mut HirdApp) {
    let tailnet = &app.client.state.tailnet;
    if !app.client.state.hub.tailnet_migrate {
        return;
    }
    let ssh = ssh_targets(app);
    let dismissed = wz::card_dismissed(&app.ui.tailnet_card_dismissed, &ssh);
    let Some(card) = wz::desktop_card(&tailnet.plan, tailnet.run.as_ref(), dismissed || ssh.is_empty() && tailnet.run.is_none(), &ssh) else { return };
    let p = app.p;
    let mut chosen = None;
    let frame = egui::Frame::new().fill(p.hover).corner_radius(hird_core::design::radius::CONTROL).inner_margin(space::M);
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        draw_card(ui, &p, &card, &mut chosen);
    });
    ui.add_space(space::SECTION_GAP);
    match chosen {
        Some(CardAct::Start) => {
            app.client.tailnet_wizard_open(None);
        }
        Some(CardAct::Open) => {
            app.client.tailnet_wizard_open(None);
        }
        Some(CardAct::NotNow) => {
            app.ui.tailnet_card_dismissed = ssh.iter().map(|t| t.to_string()).collect();
            app.persist_prefs();
        }
        None => {}
    }
    if chosen.is_some() {
        ui.ctx().request_repaint();
    }
}

fn draw_card(ui: &mut Ui, p: &Palette, card: &Card, chosen: &mut Option<CardAct>) {
    let anchor = format!("{BASE}.card");
    let response = paragraph(ui, p, &card.text, text::UI);
    ux_side::record_visible(ui, &anchor, Anchor { visual: response.rect, hit: None, text: Some(response.rect) });
    if let Some(detail) = &card.detail {
        caption_paragraph(ui, p, detail);
    }
    ui.add_space(space::S);
    ui.horizontal(|ui| {
        for b in &card.buttons {
            let button = Button { act: Act::Hide, label: b.label.to_owned(), enabled: true, reason: None, primary: b.primary };
            let id = match b.act {
                CardAct::Start => "start",
                CardAct::Open => "open",
                CardAct::NotNow => "notNow",
            };
            if press(ui, p, &button, &format!("{anchor}.action.{id}")) {
                *chosen = Some(b.act);
            }
        }
    });
}

fn ssh_targets(app: &HirdApp) -> Vec<TargetId> {
    app.client
        .state
        .targets
        .iter()
        .filter(|t| matches!(t.entry.transport, hird_protocol::attach::TargetTransport::Ssh(_)))
        .map(|t| t.entry.id.clone())
        .collect()
}

/// Settings → Targets opened: the quiet check behind the card (at most once an hour).
pub(crate) fn quiet_check(app: &mut HirdApp) {
    let ssh = ssh_targets(app);
    let dismissed = wz::card_dismissed(&app.ui.tailnet_card_dismissed, &ssh);
    app.client.tailnet_quiet_check(dismissed);
}
