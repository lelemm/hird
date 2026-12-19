//! Targets layout and its bindings to the desktop controller.

use crate::anchors::PopupSurface as _;
use super::{caption_paragraph, heading, paragraph, single_line, tip};

use std::sync::mpsc;

use egui::{Id, Rect, Response, Sense, Ui, pos2, vec2};
use hird_core::attention::Mark;
use hird_core::design::sheet::{ButtonVariant, SelectorStyle};
use hird_core::design::{
    control, depth, line, radius, row, settings as metrics, space, text,
};
use hird_core::settings::targets_page::{
    self as model, ActionId, ActionStyle, ActionView, Confirmation, DistroControl, Field, FieldId,
    Flow, Row, RowKind, Section, SectionId, Status, Step, Tone,
};
use hird_core::ssh_setup::{Credential, Phase, Revoke, RevokePhase, SignInMethod};
use hird_protocol::TargetId;
use hird_protocol::attach::{SshTransport, TargetTransport, WslTransport};

use super::{RevokePanel, SshPanel, read_ssh_config_hosts};
use crate::anchors::Anchor;
use crate::app::{Action, Menu, HirdApp};
use crate::theme::Palette;
use crate::{ux, ux_dialog, ux_side};

pub(crate) mod wizard;

#[derive(Debug)]
pub(super) struct PendingConfirmation {
    view: Confirmation,
    target: Option<TargetId>,
    opener: Id,
}

/// Which inline flow: the SSH section's, or the Tailscale section's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FlowKind {
    Ssh,
    Tailnet,
}

impl FlowKind {
    fn prefix(self) -> &'static str {
        match self {
            Self::Ssh => "settings.flow",
            Self::Tailnet => "settings.tailnetFlow",
        }
    }

    fn step_key(self) -> Id {
        match self {
            Self::Ssh => Id::unique("settings.currentFlowStep"),
            Self::Tailnet => Id::unique("settings.currentTailnetFlowStep"),
        }
    }
}

pub(super) fn show(ui: &mut Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
    poll_import(app);
    record_ready(app, actions);
    if app.client.state.tailnet.add.is_none() {
        // The flow closed (or a switch replaced it): its draft and secrets go with it.
        app.ui.set.tailnet_draft = None;
    }
    if !app.ui.set.wsl_add_open {
        ui.data_mut(|data| data.remove::<bool>(Id::unique("settings.distroFocused")));
    }
    let distro = app.ui.set.wsl_add_open.then_some(model::DistroInput {
        distro: &app.ui.set.wsl_distro,
        user: &app.ui.set.wsl_user,
    });
    // Move to Tailscale: the wizard takes the page while it is open.
    if app.client.state.tailnet.wizard.is_some() {
        wizard::show(ui, app, actions);
        confirmation(ui, app, actions);
        return;
    }
    let mut view = model::targets_page(&app.client.state, app.host_windows, distro, flow_view(app));
    view.tailnet_flow = tailnet_flow_view(app);
    let p = app.p;
    ui.spacing_mut().item_spacing = vec2(space::S, 0.0);
    heading(ui, &p, &view.title, text::TITLE, "settings.title");
    ui.add_space(space::SECTION_GAP);
    wizard::card(ui, app);
    ui.spacing_mut().item_spacing = vec2(space::S, 0.0);
    let last = view.sections.len().saturating_sub(1);
    for (index, section) in view.sections.iter().enumerate() {
        section_header(ui, app, section);
        ui.add_space(space::S);
        let columns = Columns::new(ui, section);
        for row in &section.rows {
            target_row(ui, app, actions, row, &columns);
            if row.target.is_some() && app.ui.set.target_defaults.as_ref().is_some_and(|d| Some(&d.target) == row.target.as_ref()) {
                ui.add_space(space::S);
                defaults_plate(ui, app, &row.name);
                ui.add_space(space::S);
            }
            for warning in &row.warnings {
                status_row(ui, &p, warning);
            }
        }
        if let Some(note) = &section.note {
            ui.add_space(section.note_gap());
            caption_paragraph(ui, &p, note);
        }
        if section.id == SectionId::Ssh {
            if let Some(ref flow) = view.ssh_flow {
                ui.add_space(space::L);
                inline_flow(ui, app, actions, flow, FlowKind::Ssh);
            } else {
                reset_flow_focus(ui);
            }
        }
        if section.id == SectionId::Tailnet {
            if let Some(ref flow) = view.tailnet_flow {
                ui.add_space(space::L);
                inline_flow(ui, app, actions, flow, FlowKind::Tailnet);
            } else {
                ui.data_mut(|data| data.remove::<Step>(FlowKind::Tailnet.step_key()));
            }
        }
        if section.id == SectionId::Wsl
            && let Some(add) = &view.add_distro
        {
            ui.add_space(space::L);
            add_distro(ui, app, actions, add);
        }
        if index != last {
            ui.add_space(space::SECTION_GAP);
        }
    }
    let focus = ui.memory(|mem| mem.focused());
    ui.data_mut(|data| data.insert_temp(Id::unique("settings.lastTargetFocus"), focus));
    confirmation(ui, app, actions);
    projects_folder_editor(ui, app);
}

/// Settings → Targets › Projects folder… (cross-machine-projects): the folder, typed or
/// chosen with the machine's folder picker; Save sends it (`target/setProjectsFolder`).
fn projects_folder_editor(ui: &Ui, app: &mut HirdApp) {
    let Some((target, folder)) = app.ui.projects_folder_edit.clone() else { return };
    let machine = app.client.state.target_name(&target).to_string();
    let view = model::projects_folder_dialog(&machine, &folder);
    for event in ux_dialog::show(ui.ctx(), &app.p, &view) {
        match event {
            ux_dialog::Event::Edit(name, text) if name == "folder" => app.ui.projects_folder_edit = Some((target.clone(), text)),
            ux_dialog::Event::Press(name, _) if name == "browse" => {
                crate::folder_picker::ensure_home(app, &target);
                crate::folder_picker::open(app, &target, if folder.trim().is_empty() { "~" } else { &folder }, crate::folder_picker::PickerFor::ProjectsFolderSetting);
            }
            ux_dialog::Event::Action(name) if name == "save" => {
                app.client.set_projects_folder(&target, &folder);
                app.ui.projects_folder_edit = None;
            }
            ux_dialog::Event::Action(name) if name == "cancel" => app.ui.projects_folder_edit = None,
            _ => {}
        }
    }
    crate::folder_picker::show(ui.ctx(), app, crate::folder_picker::PickerFor::ProjectsFolderSetting);
}

fn section_header(ui: &mut Ui, app: &mut HirdApp, section: &Section) {
    let p = app.p;
    let id = format!("settings.section.{}", section.id.as_str());
    let id = id.as_str();
    if section.actions.is_empty() {
        heading(ui, &p, &section.title, text::SECTION, id);
        return;
    }
    let layout = model::TARGET_HEADER;
    let controls: f32 = section
        .actions
        .iter()
        .map(|a| ux::button_size(ui, &button_text(a)).x + layout.action_gap)
        .sum();
    if ui.available_width() > controls + layout.minimum_title_width {
        let (rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), control::HEIGHT), Sense::hover());
        let painted = single_line(ui, rect, &section.title, text::SECTION, p.text, false);
        ux_side::record_visible(
            ui,
            id,
            Anchor {
                visual: rect,
                hit: None,
                text: Some(painted),
            },
        );
        let mut x = rect.right() - controls + layout.action_gap;
        for action in &section.actions {
            let size = ux::button_size(ui, &button_text(action));
            let hit = Rect::from_min_size(pos2(x, rect.top()), size);
            let response = action_at(
                ui,
                &p,
                action,
                &format!("{id}.action.{}", action.id.as_str()),
                hit,
            );
            if response.clicked() && action.enabled {
                open_header_action(ui, app, action.id, response.id);
            }
            x += size.x + layout.action_gap;
        }
    } else {
        heading(ui, &p, &section.title, text::SECTION, id);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = layout.action_gap;
            for (index, action) in section.actions.iter().enumerate() {
                let size = ux::button_size(ui, &button_text(action));
                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                let hit = if index == 0 {
                    rect.translate(vec2(-layout.stacked_first_outset, 0.0))
                } else {
                    rect
                };
                let anchor = format!("{id}.action.{}", action.id.as_str());
                let response = action_at(ui, &p, action, &anchor, hit);
                if response.clicked() && action.enabled {
                    open_header_action(ui, app, action.id, response.id);
                }
            }
        });
    }
}

fn button_text(action: &ActionView) -> ux::ButtonText<'_> {
    ux::ButtonText {
        variant: match (action.style, action.enabled) {
            (ActionStyle::Primary, _) => ButtonVariant::Primary,
            (ActionStyle::Danger, true) => ButtonVariant::Danger,
            _ => ButtonVariant::Quiet,
        },
        label: &action.label,
        hint: action.key_hint.as_deref(),
    }
}

fn action_button(ui: &mut Ui, p: &Palette, action: &ActionView, prefix: &str) -> Response {
    let size = ux::button_size(ui, &button_text(action));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let id = format!("{prefix}.action.{}", action.id.as_str());
    action_at(ui, p, action, &id, rect)
}

fn action_at(ui: &Ui, p: &Palette, action: &ActionView, id: &str, rect: Rect) -> Response {
    let sense = if action.enabled {
        Sense::click()
    } else {
        Sense::focusable_noninteractive()
    };
    let widget = Id::unique(id);
    if action.destructive && ui.memory(|mem| mem.has_focus(widget)) {
        ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    }
    let response = crate::ux::interact(ui, rect, widget, sense);
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Button, action.enabled, &action.label);
        info.hint_text.clone_from(&action.reason);
        info
    });
    let mut state = ux_side::state(&response, id);
    state.disabled |= !action.enabled;
    let painted = ux::paint_button(ui, p, rect, state, &button_text(action));
    if state.focused && state.disabled {
        ux::focus_ring(ui.painter(), rect, p.focus);
    }
    ux_side::record_visible(ui, id, painted);
    if let Some(reason) = &action.reason {
        tip(ui, p, &response, id, reason, state.focused || state.open);
    }
    response
}

struct Columns {
    status: f32,
    actions: Vec<(ActionId, f32)>,
    stacked: bool,
}

impl Columns {
    fn new(ui: &Ui, section: &Section) -> Self {
        let mut actions = Vec::new();
        for slot in ActionId::ROW_SLOTS {
            let width = section
                .rows
                .iter()
                .flat_map(|row| &row.actions)
                .filter(|action| action.id.row_slot() == slot)
                .map(|action| ux::button_size(ui, &button_text(action)).x)
                .fold(0.0, f32::max);
            if width > 0.0 {
                actions.push((slot, width));
            }
        }
        let status = section
            .rows
            .iter()
            .filter_map(|row| row.status.as_ref())
            .map(|s| ux_side::width(ui, &s.text, ux::font(text::UI)))
            .fold(0.0, f32::max)
            .ceil();
        let controls = actions.iter().map(|(_, width)| width).sum::<f32>() + control::TOGGLE_W;
        let cluster = controls + status + space::L * 2.0;
        let width = ui.available_width();
        let stacked = width - cluster < metrics::NAME_COLUMN_MIN;
        Self {
            status,
            actions,
            stacked,
        }
    }
}

fn target_row(
    ui: &mut Ui,
    app: &mut HirdApp,
    actions: &mut Vec<Action>,
    row: &Row,
    columns: &Columns,
) {
    let p = app.p;
    let id = format!("settings.row.{}", row.id);
    let width = ui.available_width();
    let toggle_x = width - control::TOGGLE_W;
    // Stacked and still too narrow for every button: Defaults… takes a line of its own under the
    // others, right-aligned with them, so no button leaves the row.
    let all_width: f32 = columns.actions.iter().map(|(_, w)| w).sum();
    let has_defaults = row.actions.iter().any(|a| a.id == ActionId::Defaults);
    let split = columns.stacked && has_defaults && toggle_x - space::L - all_width < 0.0;
    let line: Vec<(ActionId, f32)> = columns.actions.iter().copied().filter(|(slot, _)| !split || *slot != ActionId::Defaults).collect();
    let controls_width: f32 = line.iter().map(|(_, w)| w).sum();
    let actions_x = toggle_x - space::L - controls_width;
    let status_x = if columns.stacked {
        width
    } else {
        actions_x - space::L
    };
    let name_width = status_x - columns.status - space::L;
    let name_font = if row.kind == RowKind::WslIntegration {
        text::UI
    } else {
        text::ROW_TITLE
    };
    let caption_height = row.caption.as_ref().map_or(0.0, |_| text::CAPTION.line);
    let name_height = text::UI.line;
    let name_row = if row.caption.is_some() {
        row::TWO
    } else {
        row::ONE
    };
    let controls_row = if columns.stacked { row::ONE * if split { 2.0 } else { 1.0 } } else { 0.0 };
    let (full, _) = ui.allocate_exact_size(vec2(width, name_row + controls_row), Sense::hover());
    let toggle_left = full.left() + toggle_x;
    let actions_left = full.left() + actions_x;
    let status_right = full.left() + status_x;
    let status_left = status_right - columns.status;
    // The first controls line's middle (the only one unless Defaults… was split off).
    let control_y = if columns.stacked {
        full.bottom() - controls_row + row::ONE / 2.0
    } else {
        full.bottom() - name_row / 2.0
    };
    let name_top = full.top() + (name_row - name_height - caption_height) / 2.0;
    let name_rect = Rect::from_min_size(pos2(full.left(), name_top), vec2(name_width, name_height));
    let label = single_line(ui, name_rect, &row.name, name_font, p.text, false);
    let name = ui.interact(name_rect, Id::unique((&id, "name")), Sense::hover());
    name.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &row.name));
    if ux_side::width(ui, &row.name, ux::font(name_font)) > name_width {
        name.on_hover_text(&row.name);
    }
    if let Some(caption) = &row.caption {
        let caption_width = if columns.stacked {
            full.width()
        } else {
            name_width
        };
        let caption_box = Rect::from_min_size(
            pos2(full.left(), name_top + name_height),
            vec2(caption_width, text::CAPTION.line),
        );
        let caption_ink = single_line(ui, caption_box, caption, text::CAPTION, p.text2, false);
        if ux_side::width(ui, caption, ux::font(text::CAPTION)) > caption_box.width() {
            ui.interact(caption_ink, Id::unique((&id, "caption")), Sense::hover())
                .on_hover_text(caption);
        }
    }
    ux_side::record_visible(
        ui,
        &id,
        Anchor {
            visual: full,
            hit: None,
            text: Some(label),
        },
    );
    if let Some(status) = &row.status {
        let top = if columns.stacked {
            name_top
        } else {
            control_y - text::UI.line / 2.0
        };
        let ink = if status.tone == Tone::Muted {
            p.text2
        } else {
            p.text
        };
        let status_box = Rect::from_min_max(
            pos2(status_left, top),
            pos2(status_right, top + text::UI.line),
        );
        let painted = single_line(ui, status_box, &status.text, text::UI, ink, true);
        ux_side::record_visible(
            ui,
            format!("{id}.status"),
            Anchor {
                visual: status_box,
                hit: None,
                text: Some(painted),
            },
        );
    }
    if let Some(on) = row.toggle {
        let hit = ux::toggle_hit(toggle_left - space::XS, control_y);
        let toggle_id = format!("{id}.toggle");
        let response = crate::ux::interact(ui, hit, Id::unique(&toggle_id), Sense::click());
        response
            .widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, &row.name));
        ux_side::record_visible(
            ui,
            toggle_id.clone(),
            ux::paint_toggle(
                ui.painter(),
                &p,
                hit,
                ux_side::state(&response, &toggle_id),
                on,
            ),
        );
        if response
            .on_hover_text(if on { "Disable" } else { "Enable" })
            .clicked()
        {
            actions.push(match &row.target {
                Some(target) => Action::TargetEnabled(target.clone(), !on),
                None => Action::WslOn(!on),
            });
        }
    }
    let mut x = actions_left;
    let defaults_y = full.bottom() - row::ONE / 2.0;
    let slots = line.iter().copied().chain(split.then_some((ActionId::Defaults, 0.0)));
    for (slot, width) in slots {
        if let Some(action) = row.actions.iter().find(|action| {
            action.id.row_slot() == slot
        }) {
            let size = ux::button_size(ui, &button_text(action));
            let hit = if split && slot == ActionId::Defaults {
                // Its own line, its right edge under the last button's.
                Rect::from_min_size(pos2(actions_left + controls_width - size.x, defaults_y - size.y / 2.0), size)
            } else {
                Rect::from_min_size(pos2(x + width - size.x, control_y - size.y / 2.0), size)
            };
            let response = action_at(
                ui,
                &p,
                action,
                &format!("{id}.action.{}", action.id.as_str()),
                hit,
            );
            if response.clicked()
                && action.enabled
                && let Some(target) = &row.target
            {
                target_action(ui, app, actions, target, action, response.id);
            }
        }
        x += width;
    }
}

fn target_action(
    ui: &Ui,
    app: &mut HirdApp,
    actions: &mut Vec<Action>,
    target: &TargetId,
    action: &ActionView,
    opener: Id,
) {
    if let Some(confirm) = &action.confirm {
        ui.memory_mut(|mem| mem.request_focus(opener));
        app.ui.set.target_confirmation = Some(PendingConfirmation {
            view: (**confirm).clone(),
            target: Some(target.clone()),
            opener,
        });
        return;
    }
    match action.id {
        ActionId::Defaults => {
            app.ui.set.target_defaults = hird_core::target_defaults::Plate::open(&app.client.state, target);
        }
        ActionId::Retry => actions.push(Action::Retry(target.clone())),
        // With the wizard, Use Tailscale… opens it with this one target ticked.
        ActionId::UseTailscale => {
            app.client.tailnet_wizard_open(Some([target.clone()].into()));
            ui.ctx().request_repaint();
        }
        ActionId::UpdateDaemon => actions.push(Action::UpdateDaemon(target.clone())),
        ActionId::ProjectsFolder => {
            let current = app.client.state.projects_folders.get(target).cloned().flatten().unwrap_or_default();
            app.ui.projects_folder_edit = Some((target.clone(), current));
        }
        ActionId::SetUp => {
            if let Some(entry) = app.client.state.target(target)
                && let TargetTransport::Ssh(transport) = &entry.entry.transport
            {
                app.ui.set.ssh_opener = Some(opener);
                app.ui.set.ssh = Some(SshPanel::new(
                    app.now(),
                    Some((target.clone(), transport, entry.entry.name.as_str())),
                ));
                app.ui.set.revoke = None;
                app.ui.set.ssh_config_hosts = None;
                app.ui.set.ssh_import = None;
                reset_flow_focus(ui);
            }
        }
        _ => {}
    }
}

fn focus_before_escape(ui: &Ui) -> Option<Id> {
    ui.memory(|mem| mem.focused()).or_else(|| {
        // Egui clears its focused widget before dispatching Escape to the frame.
        let previous = ui.data(|data| {
            data.get_temp::<Option<Id>>(Id::unique("settings.lastTargetFocus"))
                .flatten()
        });
        previous.filter(|&id| ui.memory(|mem| mem.had_focus_last_frame(id)))
    })
}

fn focus_in(ui: &Ui, focused: Option<Id>, rect: Rect) -> bool {
    focused
        .and_then(|id| ui.ctx().read_response(id))
        .is_some_and(|response| {
            response.layer_id == ui.layer_id() && rect.contains(response.rect.center())
        })
}

fn close_distro(ui: &Ui, app: &mut HirdApp) {
    app.ui.set.wsl_add_open = false;
    app.ui.set.wsl_distro.clear();
    app.ui.set.wsl_user.clear();
    ui.memory_mut(|mem| mem.request_focus(Id::unique("settings.section.wsl.action.openDistro")));
    ui.ctx().request_repaint();
}

fn add_distro(ui: &mut Ui, app: &mut HirdApp, actions: &mut Vec<Action>, view: &model::AddDistro) {
    let prefix = "settings.flow.addDistro";
    let p = app.p;
    let focus_key = Id::unique("settings.distroFocused");
    let focus = !matches!(view.picker, DistroControl::Loading)
        && ui.data_mut(|data| {
            let focus = data.get_temp::<bool>(focus_key).is_none();
            data.insert_temp(focus_key, true);
            focus
        });
    let focused = focus_before_escape(ui);
    let panel = inline_plate(ui, &p, prefix, &view.title, |ui, p| {
        distro_form(ui, p, app, actions, view, prefix)
    });
    let rect = panel.response.rect;
    let submitted = panel.inner;
    if focus {
        if app.ui.menu != Some(Menu::WslDistro) {
            let field = if view.user.invalid.is_some() {
                "settings.flow.addDistro.field.user"
            } else {
                "settings.flow.addDistro.field.distro"
            };
            ui.memory_mut(|mem| mem.request_focus(Id::unique(field)));
        }
        reveal_flow(ui, rect);
    }
    if app.ui.menu.is_none()
        && app.ui.set.target_confirmation.is_none()
        && focus_in(ui, focused, rect)
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        close_distro(ui, app);
        return;
    }
    if submitted {
        let distro = match &view.picker {
            DistroControl::Choose { selected, .. } => selected.clone(),
            DistroControl::Typed { .. } => {
                Some(app.ui.set.wsl_distro.trim().to_owned()).filter(|d| !d.is_empty())
            }
            DistroControl::Loading => None,
        };
        if let Some(distro) = distro {
            let user = Some(app.ui.set.wsl_user.trim().to_owned()).filter(|user| !user.is_empty());
            let name = match &user {
                Some(user) => format!("wsl: {distro} ({user})"),
                None => format!("wsl: {distro}"),
            };
            actions.push(Action::AddTarget(
                name,
                TargetTransport::Wsl(WslTransport { distro, user }),
            ));
            app.client.choose_wsl_distro(None);
            close_distro(ui, app);
        }
    }
}
fn distro_form(
    ui: &mut Ui,
    p: &Palette,
    app: &mut HirdApp,
    actions: &mut Vec<Action>,
    view: &model::AddDistro,
    prefix: &str,
) -> bool {
    ui.add_space(depth::DIALOG_GROUP_GAP);
    let mut submitted = false;
    let mut field_enter = false;
    let width = ((ui.available_width() - space::S) / 2.0).min(metrics::DISTRO_FIELD_MAX);
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| match &view.picker {
            DistroControl::Typed { .. } => {
                let response = edit_field(
                    ui,
                    &p,
                    prefix,
                    &view.distro,
                    width,
                    &mut app.ui.set.wsl_distro,
                );
                field_enter |=
                    response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            }
            _ => distro_choice(ui, app, view, prefix, width),
        });
        ui.vertical(|ui| {
            let response = edit_field(ui, p, prefix, &view.user, width, &mut app.ui.set.wsl_user);
            field_enter |= response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        });
    });
    ui.add_space(depth::DIALOG_GROUP_GAP);
    if let DistroControl::Typed { message } = &view.picker {
        paragraph(ui, p, message, text::CAPTION);
    }
    paragraph(ui, p, &view.note, text::CAPTION);
    ui.add_space(depth::DIALOG_ACTIONS_GAP);
    let reason = view
        .user
        .invalid
        .is_none()
        .then(|| {
            view.actions
                .iter()
                .find_map(|action| action.reason.as_deref())
        })
        .flatten();
    let buttons_width = view
        .actions
        .iter()
        .map(|action| ux::button_size(ui, &button_text(action)).x + space::S)
        .sum::<f32>();
    let inline_reason = reason.is_some_and(|why| {
        ui.available_width()
            >= buttons_width + space::M + ux_side::width(ui, why, ux::font(text::CAPTION))
    });
    ui.horizontal_wrapped(|ui| {
        ui.set_min_height(control::HEIGHT);
        for action in &view.actions {
            let response = action_button(ui, p, action, prefix);
            if action.enabled
                && (response.clicked() || action.id == ActionId::AddDistro && field_enter)
            {
                match action.id {
                    ActionId::Refresh => actions.push(Action::LoadDistros),
                    ActionId::AddDistro => submitted = true,
                    ActionId::Close => close_distro(ui, app),
                    _ => {}
                }
            }
        }
        if inline_reason && let Some(reason) = reason {
            ui.add_space(space::XS);
            let caption = egui::Label::new(
                egui::RichText::new(reason)
                    .font(ux::font(text::CAPTION))
                    .color(p.text2),
            );
            let response = ui.add_sized(vec2(0.0, control::HEIGHT), caption);
            record_distro_reason(ui, prefix, response.rect);
        }
    });
    if !inline_reason && let Some(reason) = reason {
        ui.add_space(space::S);
        let response = paragraph(ui, p, reason, text::CAPTION);
        record_distro_reason(ui, prefix, response.rect);
    }
    submitted
}

fn record_distro_reason(ui: &Ui, prefix: &str, rect: Rect) {
    ux_side::record_visible(
        ui,
        format!("{prefix}.reason"),
        Anchor {
            visual: rect,
            hit: None,
            text: Some(rect),
        },
    );
}

fn distro_choice(
    ui: &mut Ui,
    app: &mut HirdApp,
    view: &model::AddDistro,
    prefix: &str,
    width: f32,
) {
    let p = app.p;
    let id = format!("{prefix}.field.distro");
    field_label(ui, &p, &view.distro, width);
    let (rect, _) = ui.allocate_exact_size(vec2(width, control::HEIGHT), Sense::hover());
    let rect = rect.translate(vec2(-space::S, 0.0));
    let DistroControl::Choose { options, selected } = &view.picker else {
        let painted = ux::paint_selector(
            ui,
            &p,
            rect,
            SelectorStyle::S1,
            hird_core::design::Interaction {
                disabled: true,
                ..Default::default()
            },
            "",
            &view.distro.placeholder,
        );
        ux_side::record_visible(ui, id, painted);
        return;
    };
    let response = crate::ux::interact(ui, rect, Id::unique(&id), Sense::click());
    let value = selected.as_deref().unwrap_or(&view.distro.placeholder);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, value));
    if response.clicked() {
        app.ui.toggle_menu(Menu::WslDistro);
    }
    let mut open = app.ui.menu == Some(Menu::WslDistro);
    let mut state = ux_side::state(&response, &id);
    state.open |= open;
    let shown = ux_side::elided(ui, value, &ux::font(text::UI), p.text, width - space::XL);
    ux_side::record_visible(
        ui,
        &id,
        ux::paint_selector(ui, &p, rect, SelectorStyle::S1, state, "", shown.text()),
    );
    let entries: Vec<_> = options
        .iter()
        .map(|option| {
            ux_side::Entry::Item(
                ux_side::MenuRow::new(&option.label)
                    .trailing(&option.detail)
                    .checked(selected.as_ref() == Some(&option.value))
                    .id(format!("settings.wsl.{}", option.value)),
            )
        })
        .collect();
    let mut picked = None;
    let menu = model::DISTRO_MENU;
    let edge = if menu.right_aligned { ux_side::AnchorEdge::Right } else { ux_side::AnchorEdge::Left };
    ux_side::placed_on_edge(
        ux_side::popup(egui::Popup::from_response(&response)),
        response.rect,
        edge,
    )
    .kind(egui::PopupKind::Menu)
    .open_bool(&mut open)
    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
    .show_surface("settings", |ui| {
        picked = ux_side::menu_body(
            ui,
            &p,
            egui::Id::unique("settings-distros"),
            &entries,
            menu.min_outer_width - 2.0 * hird_core::design::menu::PAD,
            response.id,
        );
    });
    if let Some(index) = picked {
        app.client
            .choose_wsl_distro(Some(options[index].value.clone()));
        response.request_focus();
        open = false;
    }
    if !open && app.ui.menu == Some(Menu::WslDistro) {
        app.ui.menu = None;
    }
}

fn local_key_picker(app: &HirdApp) -> bool {
    #[cfg(all(feature = "desktop", feature = "hub"))]
    return !app.hub.as_ref().is_some_and(|hub| hub.config.is_remote());
    #[cfg(not(all(feature = "desktop", feature = "hub")))]
    {
        let _ = app;
        false
    }
}

pub(crate) fn flow_view(app: &HirdApp) -> Option<Flow> {
    if let Some(panel) = &app.ui.set.revoke {
        return Some(model::revoke_flow(
            &panel.revoke,
            app.client.state.ssh_records.get(&panel.target),
        ));
    }
    if let Some(panel) = &app.ui.set.ssh {
        return Some(model::setup_flow(
            &panel.setup,
            model::SetupInput {
                host: &panel.host,
                port: &panel.port,
                method: panel.method,
                credential_revealed: match panel.method {
                    SignInMethod::Password => panel.show,
                    SignInMethod::KeyFile => panel.show_passphrase,
                },
                local_key_picker: local_key_picker(app),
            },
        ));
    }
    if app.ui.set.ssh_import.is_some() {
        return Some(model::import_flow_loading());
    }
    app.ui
        .set
        .ssh_config_hosts
        .as_deref()
        .map(model::import_flow)
}

pub(crate) fn poll_import(app: &mut HirdApp) {
    if let Some(receiver) = &app.ui.set.ssh_import {
        match receiver.try_recv() {
            Ok(hosts) => {
                app.ui.set.ssh_import = None;
                app.ui.set.ssh_config_hosts = Some(hosts);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                app.ui.set.ssh_import = None;
                app.ui.set.ssh_config_hosts = Some(Vec::new());
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
    for panel in [app.ui.set.ssh.as_mut(), app.ui.set.tailnet_draft.as_mut()].into_iter().flatten() {
        poll_key_picker(panel);
    }
}

fn poll_key_picker(panel: &mut SshPanel) {
    if let Some(receiver) = &panel.key_picker
    {
        match receiver.try_recv() {
            Ok(path) => {
                panel.key_picker = None;
                if let Some(path) = path {
                    panel.key_path = path.to_string_lossy().into_owned();
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => panel.key_picker = None,
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
}

/// An SSH setup or a Revoke is running: neither panel may be replaced.
pub(crate) fn ssh_busy(app: &HirdApp) -> bool {
    app.ui
        .set
        .ssh
        .as_ref()
        .is_some_and(|panel| panel.setup.work().is_some())
        || app
            .ui
            .set
            .revoke
            .as_ref()
            .is_some_and(|panel| panel.revoke.phase == RevokePhase::Working)
}

fn open_header_action(ui: &Ui, app: &mut HirdApp, action: ActionId, opener: Id) {
    if action == ActionId::OpenDistro {
        app.ui.set.wsl_add_open = true;
        ui.ctx().request_repaint();
    } else if action == ActionId::MoveToTailscale {
        app.client.tailnet_wizard_open(None);
        ui.ctx().request_repaint();
    } else if action == ActionId::AddMachine {
        open_add_machine(app);
        ui.data_mut(|data| data.remove::<Step>(FlowKind::Tailnet.step_key()));
        ui.ctx().request_repaint();
    } else {
        open_ssh_flow(ui, app, action, opener);
        ui.ctx().request_repaint();
    }
}

fn open_ssh_flow(ui: &Ui, app: &mut HirdApp, action: ActionId, opener: Id) {
    if ssh_busy(app) {
        return;
    }
    app.ui.set.ssh_opener = Some(opener);
    app.ui.set.ssh = None;
    app.ui.set.revoke = None;
    app.ui.set.ssh_config_hosts = None;
    app.ui.set.ssh_import = None;
    reset_flow_focus(ui);
    match action {
        ActionId::AddSsh => app.ui.set.ssh = Some(SshPanel::new(app.now(), None)),
        ActionId::Import => start_import(app),
        _ => {}
    }
}

/// **Add machine…**: the client's flow, and a fresh draft for its name, user and sign-in.
pub(crate) fn open_add_machine(app: &mut HirdApp) -> bool {
    if !app.client.tailnet_add_open() {
        return false;
    }
    let mut draft = SshPanel::new(app.now(), None);
    draft.user.clear();
    app.ui.set.tailnet_draft = Some(draft);
    true
}

/// The Tailscale section's flow, bound to the Add machine draft.
pub(crate) fn tailnet_flow_view(app: &HirdApp) -> Option<Flow> {
    let draft = app.ui.set.tailnet_draft.as_ref();
    let method = draft.map_or(SignInMethod::Password, |d| d.method);
    model::tailnet_flow(
        &app.client.state,
        model::TailnetFlowInput {
            method,
            credential_revealed: draft.is_some_and(|d| match method {
                SignInMethod::Password => d.show,
                SignInMethod::KeyFile => d.show_passphrase,
            }),
            local_key_picker: local_key_picker(app),
        },
    )
}

pub(crate) fn start_import(app: &mut HirdApp) {
    let (tx, rx) = mpsc::channel();
    let ctx = app.ctx.clone();
    app.ui.set.ssh_import = Some(rx);
    std::thread::spawn(move || {
        let _ = tx.send(read_ssh_config_hosts());
        ctx.request_repaint();
    });
}

pub(crate) fn cancel_import(app: &mut HirdApp) {
    app.ui.set.ssh_import = None;
    app.ui.set.ssh_config_hosts = None;
}

fn record_ready(app: &mut HirdApp, actions: &mut Vec<Action>) {
    let Some(panel) = app.ui.set.ssh.as_mut() else {
        return;
    };
    if let Phase::Ready(record) = &panel.setup.phase
        && !panel.recorded
    {
        let conn = &panel.setup.conn;
        let id = panel
            .existing
            .clone()
            .unwrap_or_else(|| TargetId::new(conn.name.clone()));
        if panel.existing.is_some() {
            actions.push(Action::TargetEnabled(id.clone(), true));
        } else {
            let transport = SshTransport {
                host: conn.host.clone(),
                port: (conn.port != 22).then_some(conn.port),
                user: Some(conn.user.clone()),
                via: None,
            };
            actions.push(Action::AddTarget(
                conn.name.clone(),
                TargetTransport::Ssh(transport),
            ));
        }
        actions.push(Action::SetRecord(id, record.clone()));
        panel.recorded = true;
    }
}

fn reset_flow_focus(ui: &Ui) {
    ui.data_mut(|data| data.remove::<Step>(Id::unique("settings.currentFlowStep")));
}

pub(crate) fn inline_plate<R>(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    title: &str,
    body: impl FnOnce(&mut Ui, &Palette) -> R,
) -> egui::InnerResponse<R> {
    let frame = egui::Frame::NONE
        .fill(p.panel)
        .corner_radius(radius::CARD)
        .inner_margin(egui::Margin::same(space::L as i8))
        .show(ui, |ui| {
            heading(ui, p, title, text::SECTION, &format!("{id}.title"));
            body(ui, &p.on_panel())
        });
    ux_side::record_visible(
        ui,
        id,
        Anchor {
            visual: frame.response.rect,
            hit: None,
            text: None,
        },
    );
    frame
}

/// **Defaults…** (target-default-tier): the target's **New threads start in** — Harness
/// default, Read only, Ask, Auto or Full access, by tier, from the descriptor Android's panel also
/// uses. Saving Full access first asks once, naming the target.
fn defaults_plate(ui: &mut Ui, app: &mut HirdApp, target_name: &str) {
    use hird_core::target_defaults as td;
    let Some(mut plate) = app.ui.set.target_defaults.clone() else { return };
    let p = app.p;
    let mut save = false;
    let mut cancel = false;
    let mut confirm = false;
    let blocked = plate.save_blocked(&app.client.state);
    let title = if plate.confirming { td::confirm_title(target_name) } else { td::TITLE.to_owned() };
    inline_plate(ui, &p, "settings.targets.defaults", &title, |ui, p| {
        if plate.confirming {
            ui.label(egui::RichText::new(td::confirm_body(target_name)).color(p.text));
        } else {
            ui.label(td::FIELD);
            for option in td::options() {
                let response = ui.radio(plate.key == option.key, option.label);
                if response.clicked() {
                    plate.key = option.key;
                    plate.error = None;
                }
                ux_side::record_visible(ui, format!("settings.targets.defaults.{}", option.key),
                    Anchor { visual: response.rect, hit: Some(response.rect), text: None });
                ui.label(egui::RichText::new(option.detail).color(p.text2));
                ui.add_space(space::S);
            }
            ui.label(egui::RichText::new(td::NOTE).color(p.text2));
        }
        if let Some(error) = &plate.error {
            ui.label(egui::RichText::new(error).color(p.needs));
        }
        ui.add_space(space::L);
        ui.horizontal(|ui| {
            if plate.confirming {
                // Cancel first and focused by default: the dangerous choice is a deliberate act.
                cancel = ui.button("Cancel").clicked();
                let r = ui.add(egui::Button::new(egui::RichText::new(td::CONFIRM_FULL_ACCESS).color(p.needs)));
                ux_side::record_visible(ui, "settings.targets.defaults.confirm", Anchor { visual: r.rect, hit: Some(r.rect), text: None });
                confirm = r.clicked();
            } else {
                let r = ui.add_enabled(blocked.is_none(), egui::Button::new(td::SAVE));
                ux_side::record_visible(ui, "settings.targets.defaults.submit", Anchor { visual: r.rect, hit: Some(r.rect), text: None });
                save = r.clicked();
                if let Some(reason) = blocked {
                    r.on_disabled_hover_text(reason);
                }
                cancel = ui.button("Cancel").clicked();
            }
        });
    });
    if save && plate.needs_confirmation() {
        plate.confirming = true;
    } else if (save || confirm) && let Some(option) = td::option(plate.key) {
        if app.client.set_target_default_tier(&plate.target, option.tier) {
            app.ui.set.target_defaults = None;
            return;
        }
        plate.confirming = false;
        plate.error = Some("This hub cannot keep a target's default mode; update it first.".into());
    }
    if cancel || ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        if plate.confirming {
            plate.confirming = false;
        } else {
            app.ui.set.target_defaults = None;
            return;
        }
    }
    app.ui.set.target_defaults = Some(plate);
}

fn reveal_flow(ui: &Ui, rect: Rect) {
    let rect = rect.expand2(vec2(0.0, space::XL));
    if rect.height() <= ui.clip_rect().height() {
        ui.scroll_to_rect(rect, None);
    } else {
        let start =
            Rect::from_min_size(rect.min, vec2(rect.width(), text::SECTION.line + space::XL));
        ui.scroll_to_rect(start, Some(egui::Align::Min));
    }
}

pub(super) fn inline_flow(ui: &mut Ui, app: &mut HirdApp, actions: &mut Vec<Action>, flow: &Flow, kind: FlowKind) {
    let p = app.p;
    let id = format!("{}.{}", kind.prefix(), flow.step.as_str());
    let step_key = kind.step_key();
    let focus_new = ui.data_mut(|data| {
        let old = data.get_temp::<Step>(step_key);
        data.insert_temp(step_key, flow.step);
        old != Some(flow.step)
    });
    let focused = focus_before_escape(ui);
    let mut activated = None;
    let frame = inline_plate(ui, &p, &id, &flow.title, |ui, p| {
        if let Some(summary) = &flow.summary {
            paragraph(ui, p, summary, text::CAPTION);
        }
        let mut focus = focus_new && app.ui.set.target_confirmation.is_none();
        if !flow.statuses.is_empty() {
            ui.add_space(hird_core::settings::targets_page::SSH_SIGN_IN_LAYOUT.field_group_gap);
            for status in &flow.statuses {
                status_row(ui, p, status);
            }
        }
        if !flow.choices.is_empty() {
            ui.add_space(depth::DIALOG_GROUP_GAP);
            ui.horizontal_wrapped(|ui| {
                for choice in &flow.choices {
                    let mut action_id = format!("{id}.action.{}", choice.id.as_str());
                    if let Some(argument) = &choice.argument {
                        action_id.push('.');
                        action_id.push_str(argument);
                    }
                    let size = ux::button_size(ui, &button_text(choice));
                    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                    if flow.selected == Some(choice.id) {
                        ui.painter().rect_filled(rect, radius::CONTROL, p.selected);
                    }
                    let response = action_at(ui, p, choice, &action_id, rect);
                    if focus && flow.fields.is_empty() {
                        response.request_focus();
                        focus = false;
                    }
                    if response.clicked() {
                        activated = Some((choice, response.id));
                    }
                }
            });
        }
        if !flow.fields.is_empty() {
            ui.add_space(depth::DIALOG_GROUP_GAP);
            let panel = match kind {
                FlowKind::Ssh => app.ui.set.ssh.as_mut(),
                FlowKind::Tailnet => app.ui.set.tailnet_draft.as_mut(),
            };
            if let Some(panel) = panel {
                let enter = flow_fields(ui, p, panel, flow, &id, &mut focus, &mut activated);
                if enter
                    && let Some(primary) = flow
                        .actions
                        .iter()
                        .find(|action| action.enabled && action.style == ActionStyle::Primary)
                {
                    activated = Some((primary, ui.scope_id()));
                }
            }
        }
        if let Some(code) = &flow.code {
            ui.add_space(depth::DIALOG_GROUP_GAP);
            paragraph(ui, p, &code.label, text::CAPTION);
            ui.add_space(space::LABEL_GAP);
            let action = code.action.as_ref().filter(|action| action.enabled);
            let copy_id = action.map(|action| format!("{id}.action.{}", action.id.as_str()));
            let copy = action
                .zip(copy_id.as_deref())
                .map(|(action, anchor)| (anchor, action.label.as_str()));
            let response = ux_dialog::wrapped_code(ui, p, &format!("{id}.code"), &code.text, copy);
            if let (Some(action), Some(response)) = (action, response)
                && response.clicked()
            {
                activated = Some((action, response.id));
            }
        }
        if let Some(note) = &flow.note {
            ui.add_space(hird_core::settings::targets_page::SSH_FLOW_ACTIONS_LAYOUT.note_gap);
            paragraph(ui, p, note, text::CAPTION);
        }
        if flow
            .actions
            .iter()
            .any(|action| !matches!(action.id, ActionId::Reveal | ActionId::Browse))
        {
            let layout = hird_core::settings::targets_page::SSH_FLOW_ACTIONS_LAYOUT;
            ui.add_space(layout.gap_before);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = layout.spacing;
                for action in flow
                    .actions
                    .iter()
                    .filter(|action| !matches!(action.id, ActionId::Reveal | ActionId::Browse))
                {
                    let response = action_button(ui, p, action, &id);
                    if focus {
                        response.request_focus();
                        focus = false;
                    }
                    if action.enabled && response.clicked() {
                        activated = Some((action, response.id));
                    }
                }
            });
        }
    });
    if focus_new {
        reveal_flow(ui, frame.response.rect);
    }
    if app.ui.set.target_confirmation.is_none()
        && focus_in(ui, focused, frame.response.rect)
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        activated = flow
            .actions
            .iter()
            .find(|action| action.key_hint.as_deref() == Some("Esc") || action.id == ActionId::Done)
            .map(|action| (action, frame.response.id));
    }
    if let Some((action, opener)) = activated {
        if let Some(confirm) = &action.confirm {
            ui.memory_mut(|mem| mem.request_focus(opener));
            app.ui.set.target_confirmation = Some(PendingConfirmation {
                view: (**confirm).clone(),
                target: None,
                opener,
            });
        } else if kind == FlowKind::Tailnet {
            apply_tailnet_flow(ui, app, flow, action);
        } else {
            apply_flow(ui, app, actions, flow, action);
        }
    }
}

fn flow_fields<'a>(
    ui: &mut Ui,
    p: &Palette,
    panel: &mut SshPanel,
    flow: &'a Flow,
    prefix: &str,
    focus: &mut bool,
    activated: &mut Option<(&'a ActionView, Id)>,
) -> bool {
    let layout = hird_core::settings::targets_page::SSH_SIGN_IN_LAYOUT;
    let mut enter = false;
    let width = (ui.available_width() - layout.column_gap) / 2.0;
    let mut field = |ui: &mut Ui, f: &Field, width: f32| {
        let response = match f.id {
            FieldId::Name => edit_field(ui, p, prefix, f, width, &mut panel.name),
            FieldId::User => edit_field(ui, p, prefix, f, width, &mut panel.user),
            FieldId::Host => edit_field(ui, p, prefix, f, width, &mut panel.host),
            FieldId::Port => edit_field(
                ui,
                p,
                prefix,
                f,
                width.min(space::XXL * 4.0),
                &mut panel.port,
            ),
            FieldId::KeyPath => edit_field(ui, p, prefix, f, width, &mut panel.key_path),
            FieldId::Password => {
                secret_field(ui, p, prefix, f, width, &mut panel.password, panel.show)
            }
            FieldId::Passphrase => secret_field(
                ui,
                p,
                prefix,
                f,
                width,
                &mut panel.passphrase,
                panel.show_passphrase,
            ),
            FieldId::Distro => unreachable!("SSH fields do not bind the distro"),
        };
        if *focus {
            response.request_focus();
            *focus = false;
        }
        enter |= ux::fully_visible(&response) && (response.has_focus() || response.lost_focus())
            && ui.input(|i| i.key_pressed(egui::Key::Enter));
    };
    if flow.step == Step::Form && width >= space::XXL * 4.0 {
        for (index, pair) in flow.fields.chunks(2).enumerate() {
            if index > 0 {
                ui.add_space(layout.field_group_gap);
            }
            ui.horizontal_top(|ui| {
                for f in pair {
                    ui.vertical(|ui| field(ui, f, width));
                }
            });
        }
    } else {
        for (index, f) in flow.fields.iter().enumerate() {
            if index > 0 {
                ui.add_space(layout.field_group_gap);
            }
            let room = ui.available_width();
            let width = width.max(room.min(layout.field_width_at_least));
            if let Some(action) = flow.actions.iter().find(|a| {
                matches!(
                    (f.id, a.id),
                    (FieldId::Password | FieldId::Passphrase, ActionId::Reveal)
                        | (FieldId::KeyPath, ActionId::Browse)
                )
            }) {
                let action_width = ux::button_size(ui, &button_text(action)).x;
                let field_width = width.min((room - action_width - layout.column_gap).max(1.0));
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| field(ui, f, field_width));
                    ui.vertical(|ui| {
                        ui.add_space(text::CAPTION.line + space::LABEL_GAP);
                        let response = action_button(ui, p, action, prefix);
                        if response.clicked() {
                            *activated = Some((action, response.id));
                        }
                    });
                });
            } else {
                field(ui, f, width);
            }
        }
    }
    enter
}

fn field_label(ui: &mut Ui, p: &Palette, field: &Field, width: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, text::CAPTION.line), Sense::hover());
    single_line(ui, rect, &field.label, text::CAPTION, p.text2, false);
    ui.add_space(space::LABEL_GAP);
}

fn edit_field(
    ui: &mut Ui,
    p: &Palette,
    prefix: &str,
    field: &Field,
    width: f32,
    value: &mut String,
) -> Response {
    field_label(ui, p, field, width);
    let anchor = format!("{prefix}.field.{}", field.id.as_str());
    let id = Id::unique(&anchor);
    let (rect, _) = ui.allocate_exact_size(vec2(width, control::HEIGHT), Sense::hover());
    let hover = ui.interact(rect, id.with("plate"), Sense::hover());
    let mut state = ux_side::state(&hover, &anchor);
    state.focused |= ui.memory(|mem| mem.has_focus(id));
    state.invalid |= field.invalid.is_some();
    let response = ux_dialog::edit_text(ui, p, rect, id, value, &field.placeholder, 1, state);
    field_tail(ui, p, field, &response, rect, &anchor);
    response
}

/// Edit the zeroizing buffer directly. A TextEdit keeps undo history, so it only binds
/// the non-secret fields.
fn secret_field(
    ui: &mut Ui,
    p: &Palette,
    prefix: &str,
    field: &Field,
    width: f32,
    value: &mut hird_core::ssh_setup::Secret,
    show: bool,
) -> Response {
    field_label(ui, p, field, width);
    let anchor = format!("{prefix}.field.{}", field.id.as_str());
    let (rect, _) = ui.allocate_exact_size(vec2(width, control::HEIGHT), Sense::hover());
    let response = ui
        .interact(rect, Id::unique(&anchor), Sense::click())
        .on_hover_cursor(egui::CursorIcon::Text);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, &field.label));
    if response.clicked() {
        response.request_focus();
    }
    if response.has_focus() {
        ui.input(|i| {
            for event in &i.events {
                match event {
                    egui::Event::Text(text) | egui::Event::Paste(text) => {
                        for c in text.chars().filter(|c| !c.is_control()) {
                            value.push(c);
                        }
                    }
                    egui::Event::Key {
                        key: egui::Key::Backspace,
                        pressed: true,
                        ..
                    } => value.pop(),
                    _ => {}
                }
            }
        });
    }
    let state = ux_side::state(&response, &anchor);
    ux_dialog::field_plate(ui, p, rect, state);
    let painter = ui.painter().with_clip_rect(
        rect.shrink2(vec2(control::INPUT_PAD_X, 0.0))
            .intersect(ui.clip_rect()),
    );
    let mut x = rect.left() + control::INPUT_PAD_X;
    let cy = rect.center().y;
    if show {
        // Lay out one glyph at a time, as the existing password widget does. A complete
        // revealed credential never enters the font cache.
        for c in value.expose().chars() {
            let galley = ux_side::galley(ui, &c.to_string(), ux::font(text::UI), p.text);
            x = ux_side::put(&painter, galley, x, rect.top(), rect.height(), p.text).right();
        }
    } else {
        for _ in 0..value.chars() {
            painter.circle_filled(pos2(x + space::XS, cy), space::HAIR, p.text);
            x += space::S;
        }
    }
    if response.has_focus() {
        painter.vline(
            x,
            (cy - space::S)..=(cy + space::S),
            egui::Stroke::new(line::HAIRLINE, p.text),
        );
    }
    ux_dialog::field_edge(ui, p, rect, state);
    field_tail(ui, p, field, &response, rect, &anchor);
    response
}

fn field_tail(
    ui: &mut Ui,
    p: &Palette,
    field: &Field,
    response: &Response,
    rect: Rect,
    anchor: &str,
) {
    ux_side::record_visible(
        ui,
        anchor,
        Anchor {
            visual: rect,
            hit: Some(rect),
            text: None,
        },
    );
    if response.gained_focus() || ux_side::last_input_was_key(ui.ctx()) {
        ux::reveal_focus(ui, response.id, rect);
    }
    if let Some(detail) = field.invalid.as_ref().or(field.detail.as_ref()) {
        ui.add_space(space::LABEL_GAP);
        ui.allocate_ui_with_layout(
            vec2(rect.width(), 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_max_width(rect.width());
                paragraph(ui, p, detail, text::CAPTION);
            },
        );
    }
}

fn status_row(ui: &mut Ui, p: &Palette, status: &Status) {
    use hird_core::settings::targets_page::FlowStatusMark;
    let rect = Rect::from_min_size(
        ui.next_widget_position(),
        vec2(ui.available_width(), text::UI.line),
    );
    let height = ux_dialog::paint_status(
        ui,
        p,
        rect,
        &status.text,
        status.detail.as_deref(),
        |center| {
            let mark = status.flow_mark();
            let ink = match mark {
                FlowStatusMark::Connected => p.mark(Mark::Done),
                FlowStatusMark::Information => p.text2,
                FlowStatusMark::Error => p.failed,
                FlowStatusMark::Warning => p.needs,
                FlowStatusMark::Running => {
                    ux::paint_mark(ui.painter(), p, center, Mark::Running, None);
                    return;
                }
            };
            if let Some(glyph) = mark.glyph() {
                ux::glyph(ui.painter(), center, row::ICON, glyph, ink);
            }
        },
    );
    ui.allocate_space(vec2(rect.width(), height));
}

fn restore_ssh_focus(ui: &Ui, app: &mut HirdApp) {
    let opener = app.ui.set.ssh_opener.take();
    let target = app
        .ui
        .set
        .revoke
        .as_ref()
        .map(|p| &p.target)
        .or_else(|| app.ui.set.ssh.as_ref().and_then(|p| p.existing.as_ref()));
    let page = model::targets_page(&app.client.state, app.host_windows, None, None);
    let fallbacks = model::ssh_focus_fallbacks(&page, target);
    let focus = opener
        .filter(|id| {
            *id == Id::unique(model::ssh_header_action_anchor(ActionId::Import))
                || fallbacks.iter().any(|anchor| *id == Id::unique(anchor))
        })
        .unwrap_or_else(|| Id::unique(&fallbacks[0]));
    ui.memory_mut(|mem| mem.request_focus(focus));
}

fn apply_flow(
    ui: &Ui,
    app: &mut HirdApp,
    actions: &mut Vec<Action>,
    flow: &Flow,
    action: &ActionView,
) {
    use ActionId as A;
    match action.id {
        A::ImportHost => {
            if let Some(host) = &action.argument {
                let mut panel = SshPanel::new(app.now(), None);
                panel.name = host.clone();
                panel.host = host.clone();
                app.ui.set.ssh = Some(panel);
                app.ui.set.ssh_config_hosts = None;
            }
        }
        A::Close | A::Done => {
            restore_ssh_focus(ui, app);
            app.ui.set.ssh = None;
            app.ui.set.revoke = None;
            app.ui.set.ssh_import = None;
            app.ui.set.ssh_config_hosts = None;
        }
        A::Copy => {
            if let Some(code) = &flow.code {
                ui.ctx().copy_text(code.text.clone());
            }
        }
        A::RetryRevoke => {
            if let Some(panel) = &mut app.ui.set.revoke {
                panel.revoke.retry(app.ssh.as_mut());
            }
        }
        A::RemovedByHand => {
            if let Some(panel) = &mut app.ui.set.revoke {
                actions.push(Action::SetRecord(
                    panel.target.clone(),
                    panel.revoke.removed_by_hand(),
                ));
            }
        }
        id => {
            let now = app.now();
            let Some(panel) = &mut app.ui.set.ssh else {
                return;
            };
            match id {
                A::Probe if hird_core::ssh_setup::form_ready(&panel.host, &panel.port) => {
                    panel.setup = hird_core::ssh_setup::SshSetup::new(panel.conn(), now)
                        .in_zone(now, app.zone);
                    panel.setup.start(app.ssh.as_mut());
                }
                A::ConfirmHost => panel.setup.confirm_host(app.ssh.as_mut()),
                A::Password => panel.method = SignInMethod::Password,
                A::KeyFile => panel.method = SignInMethod::KeyFile,
                A::Reveal => match panel.method {
                    SignInMethod::Password => panel.show = !panel.show,
                    SignInMethod::KeyFile => panel.show_passphrase = !panel.show_passphrase,
                },
                A::Browse if panel.key_picker.is_none() => {
                    let (tx, rx) = mpsc::channel();
                    panel.key_picker = Some(rx);
                    let ctx = ui.ctx().clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(crate::platform::pick_file(
                            Some("Choose an SSH key file"),
                            None,
                        ));
                        ctx.request_repaint();
                    });
                }
                A::Connect => {
                    let credential = match panel.method {
                        SignInMethod::Password => Credential::Password(panel.password.take()),
                        SignInMethod::KeyFile => Credential::KeyFile {
                            path: panel.key_path.clone(),
                            passphrase: (!panel.passphrase.is_empty())
                                .then(|| panel.passphrase.take()),
                        },
                    };
                    panel.show = false;
                    panel.show_passphrase = false;
                    panel.setup.sign_in(app.ssh.as_mut(), credential);
                }
                A::TryAgain => panel.setup.try_again(),
                _ => {}
            }
        }
    }
    ui.ctx().request_repaint();
}

/// An action of the Tailscale section's flow. Every hub call goes through the client, which
/// gives each state-changing one its own operation id.
fn apply_tailnet_flow(ui: &Ui, app: &mut HirdApp, flow: &Flow, action: &ActionView) {
    use ActionId as A;
    match action.id {
        A::ChooseMachine => {
            if let Some(node) = &action.argument
                && app.client.tailnet_add_choose(node)
                && let Some(draft) = &mut app.ui.set.tailnet_draft
            {
                draft.name = app.client.state.tailnet.add.as_ref().map(|a| a.name.clone()).unwrap_or_default();
            }
        }
        A::Back => app.client.tailnet_add_back(),
        A::ReachMachine => {
            if let Some(draft) = &app.ui.set.tailnet_draft {
                let (name, user) = (draft.name.clone(), draft.user.clone());
                app.client.tailnet_add_reach(&name, &user);
            }
        }
        A::ConfirmHost => {
            app.client.tailnet_add_confirm();
        }
        A::Copy => {
            if let Some(code) = &flow.code {
                ui.ctx().copy_text(code.text.clone());
            }
        }
        A::TryAgain => app.client.tailnet_add_try_again(),
        A::DismissInterrupted => app.client.tailnet_dismiss_interrupted(),
        A::Close | A::Done => {
            if app.client.state.tailnet.op.is_some() {
                app.client.tailnet_close_op();
            } else {
                app.client.tailnet_add_close();
                if app.client.state.tailnet.add.is_none() {
                    app.ui.set.tailnet_draft = None;
                }
            }
        }
        id => {
            let Some(draft) = &mut app.ui.set.tailnet_draft else { return };
            match id {
                A::Password => draft.method = SignInMethod::Password,
                A::KeyFile => draft.method = SignInMethod::KeyFile,
                A::Reveal => match draft.method {
                    SignInMethod::Password => draft.show = !draft.show,
                    SignInMethod::KeyFile => draft.show_passphrase = !draft.show_passphrase,
                },
                A::Browse if draft.key_picker.is_none() => {
                    let (tx, rx) = mpsc::channel();
                    draft.key_picker = Some(rx);
                    let ctx = ui.ctx().clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(crate::platform::pick_file(Some("Choose an SSH key file"), None));
                        ctx.request_repaint();
                    });
                }
                A::Connect => {
                    let credential = match draft.method {
                        SignInMethod::Password => Credential::Password(draft.password.take()),
                        SignInMethod::KeyFile => Credential::KeyFile {
                            path: draft.key_path.trim().to_owned(),
                            passphrase: (!draft.passphrase.is_empty()).then(|| draft.passphrase.take()),
                        },
                    };
                    draft.show = false;
                    draft.show_passphrase = false;
                    app.client.tailnet_add_sign_in(credential);
                }
                _ => {}
            }
        }
    }
    ui.ctx().request_repaint();
}

fn start_revoke(app: &mut HirdApp, target: Option<&TargetId>) {
    let input = if let Some(id) = target {
        if let Some(conn) = app.client.state.revoke_conn(id)
            && let Some(key) = app
                .client
                .state
                .ssh_records
                .get(id)
                .and_then(|r| r.installed())
        {
            Some((id.clone(), conn, key.clone()))
        } else {
            None
        }
    } else {
        app.ui.set.ssh.as_ref().and_then(|panel| {
            let Phase::Ready(record) = &panel.setup.phase else {
                return None;
            };
            let conn = &panel.setup.conn;
            let target = panel
                .existing
                .clone()
                .unwrap_or_else(|| TargetId::new(conn.name.clone()));
            Some((target, conn.clone(), record.installed()?.clone()))
        })
    };
    if let Some((target, conn, key)) = input {
        let now = app.now();
        let revoke = Revoke::start(conn, key, now, app.ssh.as_mut()).in_zone(now, app.zone);
        app.ui.set.revoke = Some(RevokePanel { target, revoke });
        app.ui.set.ssh = None;
        app.ui.set.ssh_config_hosts = None;
        app.ui.set.ssh_import = None;
    }
}

pub(crate) fn begin_confirmation(app: &mut HirdApp, view: Confirmation, target: Option<TargetId>) {
    app.ui.set.target_confirmation = Some(PendingConfirmation {
        view, target, opener: Id::NULL,
    });
}

pub(crate) fn confirmation_view(app: &HirdApp) -> Option<hird_core::dialog_view::DialogView> {
    Some(app.ui.set.target_confirmation.as_ref()?.view.dialog(ssh_busy(app)))
}

pub(crate) fn resolve_confirmation(app: &mut HirdApp, name: &str) {
    let Some(pending) = app.ui.set.target_confirmation.as_ref() else { return; };
    let busy = ssh_busy(app);
    if name != "cancel" && !pending.view.actions.iter().any(|action| {
        action.id.as_str() == name && action.enabled && action.disabled_reason(busy).is_none()
    }) {
        return;
    }
    let pending = app.ui.set.target_confirmation.take().unwrap();
    if let Some(action) = confirmed_target_action(name, pending.target.as_ref()) {
        app.apply(vec![action]);
    } else if pending.view.actions.iter().any(|action| action.id.as_str() == name && action.id.starts_revoke()) {
        start_revoke(app, pending.target.as_ref());
    }
}

/// What a confirmation's button does to its target: Remove, a tailnet Remove, Use Tailscale.
fn confirmed_target_action(name: &str, target: Option<&TargetId>) -> Option<Action> {
    let target = target?.clone();
    if name == ActionId::RemoveOnly.as_str() {
        Some(Action::RemoveTarget(target))
    } else if name == ActionId::RemoveTailnet.as_str() {
        Some(Action::TailnetRemove(target))
    } else if name == ActionId::SwitchTailnet.as_str() {
        Some(Action::TailnetSwitch(target))
    } else if name == ActionId::RevertTailnet.as_str() {
        Some(Action::TailnetRevert(target))
    } else if name == ActionId::ForgetSshConfirmed.as_str() {
        Some(Action::TailnetForgetSsh(target))
    } else {
        None
    }
}

fn confirmation(ui: &Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let Some(pending) = app.ui.set.target_confirmation.take() else {
        return;
    };
    let busy = ssh_busy(app);
    let view = pending.view.dialog(busy);
    for event in ux_dialog::show(ui.ctx(), &app.p, &view) {
        let ux_dialog::Event::Action(name) = event else {
            continue;
        };
        if let Some(action) = confirmed_target_action(&name, pending.target.as_ref()) {
            actions.push(action);
        } else if pending
            .view
            .actions
            .iter()
            .any(|action| action.id.as_str() == name && action.id.starts_revoke())
        {
            if ssh_busy(app) {
                continue;
            }
            if pending.target.is_some() {
                app.ui.set.ssh_opener = Some(pending.opener);
            }
            start_revoke(app, pending.target.as_ref());
        }
        ui.ctx().request_repaint();
        return;
    }
    app.ui.set.target_confirmation = Some(pending);
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_core::ssh_setup::SshConn;
    use crate::app::tests::demo_app;
    use egui::{Context, Event, Key, Modifiers, PointerButton};
    use std::{cell::RefCell, rc::Rc};
    use hird_core::demo::ssh::{ScriptedSsh, SshScript};
    use hird_core::settings::Page;
    use hird_core::ssh_setup::{
        HostKey, InstalledKey, SetupRecord, SshSetupBackend, StepError, StepReport,
    };

    #[derive(Default)]
    struct Calls {
        revocations: Vec<SshConn>,
        key_paths: Vec<String>,
        hold: bool,
        fail_cleanup: bool,
    }

    struct RecordingSsh {
        backend: ScriptedSsh,
        calls: Rc<RefCell<Calls>>,
    }

    impl SshSetupBackend for RecordingSsh {
        fn reach(&mut self, conn: &SshConn) {
            self.backend.reach(conn);
        }
        fn probe(&mut self, conn: &SshConn, key: &HostKey) {
            self.backend.probe(conn, key);
        }
        fn sign_in(&mut self, conn: &SshConn, credential: Credential) {
            if let Credential::KeyFile { path, .. } = &credential {
                self.calls.borrow_mut().key_paths.push(path.clone());
            }
            self.backend.sign_in(conn, credential);
        }
        fn install_key(&mut self, conn: &SshConn) {
            self.backend.install_key(conn);
        }
        fn verify(&mut self, conn: &SshConn, key: &InstalledKey) {
            self.backend.verify(conn, key);
        }
        fn remove_key(&mut self, conn: &SshConn, key: &InstalledKey) {
            self.backend.remove_key(conn, key);
        }
        fn revoke(&mut self, conn: &SshConn, key: &InstalledKey) {
            self.calls.borrow_mut().revocations.push(conn.clone());
            self.backend.revoke(conn, key);
        }
        fn poll(&mut self) -> Option<StepReport> {
            let calls = self.calls.borrow();
            if calls.hold {
                return None;
            }
            match self.backend.poll()? {
                StepReport::KeyRemoved(_) if calls.fail_cleanup => Some(StepReport::KeyRemoved(
                    Err(StepError::new("Cleanup failed")),
                )),
                report => Some(report),
            }
        }
    }

    struct Keyboard {
        ctx: Context,
        app: HirdApp,
        calls: Rc<RefCell<Calls>>,
        accesskit: Vec<String>,
        canaries: Vec<&'static str>,
        clipboard: Vec<String>,
        shapes: Vec<egui::epaint::ClippedShape>,
    }

    impl Keyboard {
        fn new(script: SshScript) -> Self {
            let ctx = Context::default();
            let mut app = demo_app(&ctx);
            let calls = Rc::new(RefCell::new(Calls::default()));
            app.ssh = Box::new(RecordingSsh {
                backend: ScriptedSsh::new(script),
                calls: calls.clone(),
            });
            app.apply(vec![Action::SettingsPage(Page::Targets)]);
            let mut keyboard = Self {
                ctx,
                app,
                calls,
                accesskit: vec![],
                canaries: vec![],
                clipboard: vec![],
                shapes: vec![],
            };
            keyboard.frame(Vec::new());
            keyboard.frame(Vec::new());
            keyboard
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.app.pump_demo();
            self.app.ui.set.pump_ssh(self.app.ssh.as_mut());
            let viewport = self.app.ui.layout_size.unwrap_or(vec2(1280.0, 800.0));
            let mut output = self.ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, viewport)),
                    events,
                    ..Default::default()
                },
                |ui| self.app.paint_window(ui),
            );
            output.textures_delta.clear();
            self.shapes = output.shapes;
            if let Some(update) = output.platform_output.accesskit_update {
                self.accesskit = update
                    .nodes
                    .iter()
                    .flat_map(|(_, node)| {
                        [node.label(), node.value(), node.description()]
                            .into_iter()
                            .flatten()
                            .map(str::to_owned)
                    })
                    .collect();
            }
            self.clipboard
                .extend(
                    output.platform_output.commands.into_iter().filter_map(
                        |command| match command {
                            egui::OutputCommand::CopyText(text) => Some(text),
                            _ => None,
                        },
                    ),
                );
            if !self.canaries.is_empty() {
                let view = model::targets_page(
                    &self.app.client.state,
                    self.app.host_windows,
                    None,
                    flow_view(&self.app),
                );
                let serialized = serde_json::to_string(&view).unwrap();
                let anchors = crate::anchors::to_json(
                    "canary",
                    "dark",
                    [viewport.x, viewport.y],
                    egui::Pos2::ZERO,
                    &crate::anchors::snapshot(&self.ctx),
                    &crate::anchors::regions(&self.ctx),
                    &crate::anchors::foreground(&self.ctx),
                )
                .to_string();
                for secret in &self.canaries {
                    assert!(!self.accesskit.iter().any(|text| text.contains(secret)));
                    assert!(!serialized.contains(secret));
                    assert!(!anchors.contains(secret));
                }
            }
        }

        fn minimum_window(&mut self) {
            self.app.ui.layout_size = Some(egui::Vec2::from(crate::DESKTOP_SPLIT_FIXTURE_SIZE));
            self.frame(Vec::new());
        }

        fn focused(&self, anchor: &str) -> bool {
            self.ctx.memory(|mem| mem.has_focus(Id::unique(anchor)))
        }

        fn pointer_button(&mut self, pos: egui::Pos2, pressed: bool) {
            self.frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }

        fn pointer_hit(&mut self, id: Id) -> egui::Pos2 {
            let hit = self
                .ctx
                .read_response(id)
                .unwrap_or_else(|| panic!("{id:?} is visible"))
                .rect;
            let at = hit.center();
            self.frame(vec![Event::PointerMoved(at)]);
            self.pointer_button(at, true);
            assert!(
                self.ctx
                    .read_response(id)
                    .unwrap()
                    .is_pointer_button_down_on(),
                "{id:?} at {at:?} is unobstructed"
            );
            at
        }

        fn click(&mut self, anchor: &str) {
            let id = Id::unique(anchor);
            self.tab_to(id);
            for _ in 0..18 {
                self.frame(Vec::new());
            }
            let at = self.pointer_hit(id);
            self.pointer_button(at, false);
            self.frame(Vec::new());
        }

        fn key(&mut self, key: Key) {
            let event = |pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            self.frame(vec![event(true), event(false)]);
            self.frame(Vec::new());
        }

        fn type_text(&mut self, text: &str) {
            self.frame(vec![Event::Text(text.into())]);
        }

        fn tab_to(&mut self, id: Id) {
            for _ in 0..60 {
                if self.ctx.memory(|mem| mem.has_focus(id)) {
                    return;
                }
                self.key(Key::Tab);
            }
            panic!(
                "Tab did not reach {id:?}; current focus is {:?}",
                self.ctx.memory(|m| m.focused())
            );
        }

        fn activate(&mut self, anchor: &str) {
            self.tab_to(Id::unique(anchor));
            self.key(Key::Enter);
        }

        fn step(&self) -> Option<Step> {
            flow_view(&self.app).map(|view| view.step)
        }

        fn enter_ssh_form(&mut self) {
            self.activate("settings.section.ssh.action.addSsh");
            assert_eq!(self.step(), Some(Step::Form));
            self.tab_to(Id::unique("settings.flow.form.field.name"));
            self.type_text("example-ssh");
            self.tab_to(Id::unique("settings.flow.form.field.host"));
            self.type_text("example.test");
            self.key(Key::Enter);
            assert_eq!(self.step(), Some(Step::ConfirmHost));
        }

        fn enter_new_server(&mut self) {
            self.enter_ssh_form();
            self.activate("settings.flow.confirmHost.action.confirmHost");
            assert_eq!(self.step(), Some(Step::SignIn));
            self.tab_to(Id::unique("settings.flow.signIn.field.password"));
            self.type_text("test-value");
            self.key(Key::Enter);
        }

        fn dialog_action(&mut self, action: ActionId) {
            self.tab_to(
                Id::unique(("ux-dialog", "settingsTarget"))
                    .with(format!("action.{}", action.as_str()).as_str()),
            );
            self.key(Key::Space);
        }
    }

    const ADD_SSH: &str = "settings.section.ssh.action.addSsh";
    const REMOVE_DEVBOX: &str = "settings.row.ssh:devbox.action.remove";
    const SET_UP_LEGACY: &str = "settings.row.ssh:legacy.action.setUp";

    fn dialog_button(name: &str) -> Id {
        Id::unique(("ux-dialog", "settingsTarget")).with(format!("action.{name}").as_str())
    }

    #[test]
    fn installed_key_remove_choices_dispatch_exactly_one_effect_to_the_displayed_target() {
        for choice in [ActionId::Close, ActionId::RemoveOnly, ActionId::RevokeFirst] {
            let mut keys = Keyboard::new(SshScript::Happy);
            assert!(keys.app.ui.set.target_confirmation.is_none());
            keys.app.ui.applied.clear();
            keys.activate(REMOVE_DEVBOX);
            assert!(keys.app.ui.set.target_confirmation.is_some());
            let anchor = if choice == ActionId::Close {
                "cancel"
            } else {
                choice.as_str()
            };
            keys.tab_to(dialog_button(anchor));
            if choice.destructive() {
                keys.key(Key::Enter);
                assert!(keys.app.ui.set.target_confirmation.is_some());
                assert!(keys.calls.borrow().revocations.is_empty());
                assert!(
                    !keys
                        .app
                        .ui
                        .applied
                        .iter()
                        .any(|a| matches!(a, Action::RemoveTarget(_)))
                );
            }
            if choice == ActionId::RevokeFirst {
                let at = keys.pointer_hit(dialog_button(anchor));
                keys.pointer_button(at, false);
                keys.frame(Vec::new());
            } else {
                keys.key(Key::Space);
            }
            let removed = keys
                .app
                .ui
                .applied
                .iter()
                .filter_map(|a| match a {
                    Action::RemoveTarget(id) => Some(id.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let calls = keys.calls.borrow();
            let revoked = calls
                .revocations
                .iter()
                .map(|conn| conn.host.as_str())
                .collect::<Vec<_>>();
            assert_eq!(
                removed,
                if choice == ActionId::RemoveOnly {
                    vec!["devbox"]
                } else {
                    vec![]
                }
            );
            assert_eq!(
                revoked,
                if choice == ActionId::RevokeFirst {
                    vec!["devbox.example.com"]
                } else {
                    vec![]
                }
            );
            assert!(keys.app.ui.set.target_confirmation.is_none());
        }
    }

    #[test]
    fn busy_probe_keeps_remove_confirmation_open_until_revoke_can_run() {
        crate::anchors::enable(true);
        let mut keys = Keyboard::new(SshScript::Happy);
        keys.enter_ssh_form();
        keys.calls.borrow_mut().hold = true;
        keys.activate("settings.flow.confirmHost.action.confirmHost");
        assert_eq!(keys.step(), Some(Step::Probe));
        keys.activate(REMOVE_DEVBOX);
        keys.tab_to(dialog_button("revokeFirst"));
        assert!(crate::anchors::snapshot(&keys.ctx).contains_key("dialog.settingsTarget.reason"));
        for key in [Key::Enter, Key::Space] {
            keys.key(key);
            assert_eq!(keys.step(), Some(Step::Probe));
            assert!(keys.app.ui.set.target_confirmation.is_some());
            assert!(keys.calls.borrow().revocations.is_empty());
        }
        keys.calls.borrow_mut().hold = false;
        keys.frame(Vec::new());
        assert_eq!(keys.step(), Some(Step::SignIn));
        keys.dialog_action(ActionId::RevokeFirst);
        assert_eq!(
            keys.calls.borrow().revocations[0].host,
            "devbox.example.com"
        );
        assert_eq!(keys.calls.borrow().revocations.len(), 1);
    }

    #[test]
    fn closing_ssh_steps_returns_focus_to_the_opener_or_first_remaining_row_action() {
        let mut keys = Keyboard::new(SshScript::Happy);
        keys.activate(ADD_SSH);
        keys.tab_to(Id::unique("settings.flow.form.action.close"));
        assert!(!keys.focused(ADD_SSH));
        keys.key(Key::Enter);
        assert!(keys.focused(ADD_SSH));

        keys.enter_ssh_form();
        keys.activate("settings.flow.confirmHost.action.confirmHost");
        keys.tab_to(Id::unique("settings.flow.signIn.field.password"));
        assert!(!keys.focused(ADD_SSH));
        keys.key(Key::Escape);
        assert!(keys.focused(ADD_SSH));

        keys.enter_new_server();
        keys.tab_to(Id::unique("settings.flow.ready.action.done"));
        // The new SSH record arrives after the Ready card first paints and adds a row
        // above it. Let the focused button reveal at its new position before pressing Enter.
        for _ in 0..6 { keys.frame(Vec::new()); }
        assert!(!keys.focused(ADD_SSH));
        let done = keys.ctx.read_response(Id::unique("settings.flow.ready.action.done")).unwrap();
        assert!(ux::fully_visible(&done), "Done is in view: {:?} clipped to {:?}", done.rect, done.interact_rect);
        keys.key(Key::Enter);
        assert!(keys.focused(ADD_SSH), "step {:?}, focused {:?}", keys.step(), keys.ctx.memory(|m| m.focused()));

        keys.activate(SET_UP_LEGACY);
        keys.activate("settings.flow.form.action.probe");
        keys.activate("settings.flow.confirmHost.action.confirmHost");
        keys.tab_to(Id::unique("settings.flow.signIn.field.password"));
        keys.type_text("scripted value");
        keys.activate("settings.flow.signIn.action.connect");
        keys.tab_to(Id::unique("settings.flow.ready.action.done"));
        let fallback = "settings.row.ssh:legacy.action.revoke";
        assert!(!keys.focused(fallback));
        keys.key(Key::Enter);
        assert!(keys.focused(fallback));

        let mut keys = Keyboard::new(SshScript::Unreachable);
        keys.activate("settings.row.ssh:devbox.action.revoke");
        keys.dialog_action(ActionId::Revoke);
        keys.tab_to(Id::unique("settings.flow.couldNotRevoke.action.close"));
        assert!(!keys.focused("settings.row.ssh:devbox.action.revoke"));
        keys.key(Key::Enter);
        assert!(keys.focused("settings.row.ssh:devbox.action.revoke"));
    }

    #[test]
    fn connecting_without_a_key_path_shows_validation_and_stays_in_sign_in() {
        let mut keys = Keyboard::new(SshScript::Happy);
        keys.enter_ssh_form();
        keys.activate("settings.flow.confirmHost.action.confirmHost");
        keys.activate("settings.flow.signIn.action.keyFile");
        keys.activate("settings.flow.signIn.action.connect");
        let panel = keys.app.ui.set.ssh.as_ref().unwrap();
        assert!(matches!(&panel.setup.phase, Phase::SignIn { error: Some(error) }
            if error == hird_core::ssh_setup::MISSING_KEY_PATH));
        assert!(keys.calls.borrow().key_paths.is_empty());
    }

    #[test]
    fn target_retry_import_existing_setup_and_key_file_reach_their_bindings() {
        let mut keys = Keyboard::new(SshScript::Happy);
        keys.app.ui.applied.clear();
        keys.activate("settings.row.ssh:staging.action.retry");
        let retries = keys
            .app
            .ui
            .applied
            .iter()
            .filter_map(|a| match a {
                Action::Retry(target) => Some(target.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(retries, ["staging"]);

        assert!(keys.app.ui.set.ssh.is_none());
        keys.app.ui.set.ssh_config_hosts = Some(vec!["review-alias".into()]);
        keys.frame(Vec::new());
        keys.activate("settings.flow.import.action.importHost.review-alias");
        let draft = keys.app.ui.set.ssh.as_ref().unwrap();
        assert_eq!(
            (&*draft.host, &*draft.name),
            ("review-alias", "review-alias")
        );
        keys.activate("settings.flow.form.action.close");

        keys.activate(SET_UP_LEGACY);
        assert_eq!(
            keys.app
                .ui
                .set
                .ssh
                .as_ref()
                .unwrap()
                .existing
                .as_ref()
                .unwrap()
                .as_str(),
            "legacy"
        );
        keys.activate("settings.flow.form.action.probe");
        keys.activate("settings.flow.confirmHost.action.confirmHost");
        keys.activate("settings.flow.signIn.action.keyFile");
        keys.tab_to(Id::unique("settings.flow.signIn.field.keyPath"));
        keys.type_text("/fixture/key.pem");
        keys.app.ui.applied.clear();
        assert!(keys.calls.borrow().key_paths.is_empty());
        assert_eq!(keys.step(), Some(Step::SignIn));
        keys.activate("settings.flow.signIn.action.connect");
        assert_eq!(keys.calls.borrow().key_paths, ["/fixture/key.pem"]);
        assert_eq!(keys.step(), Some(Step::Ready));
        assert_eq!(
            keys.app
                .ui
                .applied
                .iter()
                .filter(|a| matches!(a,
            Action::TargetEnabled(id, true) if id.as_str() == "legacy"))
                .count(),
            1
        );
        assert!(
            !keys
                .app
                .ui
                .applied
                .iter()
                .any(|a| matches!(a, Action::AddTarget(..)))
        );
    }

    #[test]
    fn copy_preserves_the_entire_leftover_setup_line() {
        let mut keys = Keyboard::new(SshScript::KeysRefused);
        keys.calls.borrow_mut().fail_cleanup = true;
        keys.enter_new_server();
        let draft = keys.app.ui.set.ssh.as_ref().unwrap();
        let leftover = draft.setup.leftover().unwrap().line.clone();
        keys.clipboard.clear();
        keys.activate("settings.flow.failed.action.copy");
        assert_eq!(keys.clipboard, [leftover]);
    }

    fn hub_on_tailnet() -> hird_protocol::attach::HubTailnetMachinesResult {
        use hird_protocol::attach::{HubTailnetMachine, HubTailnetMachines, HubTailnetMachinesResult};
        HubTailnetMachinesResult {
            interrupted: Vec::new(),
            hub: Some(hird_protocol::TailnetHub { node: "nHub".into(), name: "hub".into() }),
            tailnet: HubTailnetMachines {
                machines: vec![HubTailnetMachine { name: "spare".into(), host: "spare.tail0.ts.net".into(), os: "linux".into(), tailscale_ssh: true, node: "nSpare".into() }],
                unavailable: None,
            },
        }
    }

    #[test]
    fn keyboard_opens_add_machine_and_reaches_the_chosen_machine_with_its_name_and_user() {
        let mut keys = Keyboard::new(SshScript::Happy);
        keys.app.client.state.hub.tailnet_targets = true;
        keys.app.client.state.tailnet.machines = Some(Ok(hub_on_tailnet()));
        keys.frame(Vec::new());
        keys.activate("settings.section.tailnet.action.addMachine");
        assert!(keys.app.client.state.tailnet.add.is_some() && keys.app.ui.set.tailnet_draft.is_some());
        // The demo hub does not answer hub/tailnet/machines: give the list back.
        keys.app.client.state.tailnet.machines = Some(Ok(hub_on_tailnet()));
        keys.frame(Vec::new());
        keys.activate("settings.tailnetFlow.machines.action.chooseMachine.nSpare");
        assert_eq!(tailnet_flow_view(&keys.app).map(|f| f.step), Some(Step::Form));
        assert_eq!(keys.app.ui.set.tailnet_draft.as_ref().unwrap().name, "spare");
        keys.tab_to(Id::unique("settings.tailnetFlow.form.field.user"));
        keys.type_text("dev");
        keys.activate("settings.tailnetFlow.form.action.reachMachine");
        let add = keys.app.client.state.tailnet.add.as_ref().unwrap();
        assert_eq!((add.name.as_str(), add.user.as_deref()), ("spare", Some("dev")));
        assert_ne!(add.phase, hird_core::tailnet_targets::AddPhase::Form, "the host key was asked for");
    }

    /// Move to Tailscale on the desktop: the SSH header button and the row's Use Tailscale… open
    /// the wizard (the row's with that target alone), Next and Move go through the client, and
    /// Back to SSH on a moved row asks first.
    #[test]
    fn move_to_tailscale_opens_from_the_header_and_the_row_and_moves_through_the_review() {
        use hird_core::tailnet_wizard::{Page, Start};
        let mut keys = Keyboard::new(SshScript::Happy);
        let mut entries: Vec<_> = keys.app.client.state.targets.iter().map(|t| t.entry.clone()).collect();
        for id in ["box", "other"] {
            entries.push(serde_json::from_value(serde_json::json!({
                "id": id, "name": id, "transport": { "kind": "ssh", "host": format!("{id}.example.com") }, "enabled": true,
                "state": { "status": "connected", "daemon": { "build": "b", "older": false, "canUpdate": false, "schemaHashMatches": true, "tailnetEnroll": true } }
            })).unwrap());
        }
        keys.app.client.state.set_targets(entries);
        keys.app.client.state.hub.tailnet_targets = true;
        keys.app.client.state.hub.tailnet_migrate = true;
        keys.app.client.state.tailnet.machines = Some(Ok(hub_on_tailnet()));
        let plan = || Some(Ok(serde_json::from_value(serde_json::json!({ "login": "me@", "machines": [
            { "key": "node:b", "name": "box", "rows": [{ "id": "box", "name": "box", "kind": "host", "state": "ready" }] },
            { "key": "node:o", "name": "other", "rows": [{ "id": "other", "name": "other", "kind": "host", "state": "ready" }] }
        ] })).unwrap()));
        keys.frame(Vec::new());
        keys.activate("settings.section.ssh.action.moveToTailscale");
        assert!(keys.app.client.state.tailnet.wizard.is_some());
        keys.app.client.state.tailnet.plan.asking = false;
        keys.app.client.state.tailnet.plan.result = plan();
        keys.frame(Vec::new());
        keys.activate("settings.tailnetWizard.row.other.tick");
        let w = keys.app.client.state.tailnet.wizard.as_ref().unwrap();
        assert_eq!(w.chosen(keys.app.client.state.tailnet.plan.ok().unwrap()), [TargetId::new("box")]);
        keys.activate("settings.tailnetWizard.action.next");
        assert_eq!(keys.app.client.state.tailnet.wizard.as_ref().unwrap().page, Page::Review);
        keys.activate("settings.tailnetWizard.action.move");
        // Sent (the demo hub answers at once: refused, or the run).
        let w = keys.app.client.state.tailnet.wizard.as_ref().unwrap();
        assert!(w.start.is_some() || w.page == Page::Run, "{:?}", w.start);
        assert!(!matches!(w.start, Some(Start::Failed { uncertain: true, .. })));
        keys.app.client.state.tailnet.wizard = None;
        keys.frame(Vec::new());

        // The row's Use Tailscale… opens the wizard with that target alone.
        keys.activate("settings.row.ssh:other.action.useTailscale");
        keys.app.client.state.tailnet.plan.asking = false;
        keys.app.client.state.tailnet.plan.result = plan();
        let w = keys.app.client.state.tailnet.wizard.as_ref().unwrap();
        assert_eq!(w.chosen(keys.app.client.state.tailnet.plan.ok().unwrap()), [TargetId::new("other")]);
        assert!(keys.app.ui.set.target_confirmation.is_none(), "the wizard is the confirmation");
        keys.activate("settings.tailnetWizard.action.cancel");
        assert!(keys.app.client.state.tailnet.wizard.is_none());

        // Back to SSH on a moved row asks, then reverts that target.
        let target = TargetId::new("box");
        let view = model::back_to_ssh_action("box").confirm.unwrap();
        assert!(view.body.contains("HIRD stops serving this hub over Tailscale on box and reconnects over SSH."));
        begin_confirmation(&mut keys.app, *view, Some(target.clone()));
        keys.app.ui.applied.clear();
        resolve_confirmation(&mut keys.app, ActionId::RevertTailnet.as_str());
        assert!(keys.app.ui.applied.iter().any(|a| matches!(a, Action::TailnetRevert(t) if *t == target)));
    }

    #[test]
    fn use_tailscale_and_a_tailnet_remove_dispatch_from_their_confirmations() {
        let target = TargetId::new("box");
        for (choice, expect) in [(ActionId::SwitchTailnet, "switch"), (ActionId::RemoveTailnet, "remove")] {
            let mut keys = Keyboard::new(SshScript::Happy);
            let view = Confirmation { title: "t".into(), body: "b".into(), actions: vec![
                ActionView::new(choice, "Go"), ActionView::new(ActionId::Close, "Cancel"),
            ] };
            begin_confirmation(&mut keys.app, view, Some(target.clone()));
            keys.app.ui.applied.clear();
            resolve_confirmation(&mut keys.app, choice.as_str());
            let applied: Vec<_> = keys.app.ui.applied.iter().filter_map(|a| match a {
                Action::TailnetSwitch(t) if *t == target => Some("switch"),
                Action::TailnetRemove(t) if *t == target => Some("remove"),
                Action::RemoveTarget(_) => Some("plain remove"),
                _ => None,
            }).collect();
            assert_eq!(applied, [expect]);
        }
    }

    #[test]
    fn wsl_master_toggle_and_refresh_dispatch_once() {
        let mut keys = Keyboard::new(SshScript::Happy);
        keys.app.host_windows = true;
        keys.frame(Vec::new());
        assert!(!keys.app.client.state.wsl_on);
        keys.app.ui.applied.clear();
        keys.activate("settings.row.wsl.toggle");
        assert!(keys.app.client.state.wsl_on);
        assert_eq!(
            keys.app
                .ui
                .applied
                .iter()
                .filter(|a| matches!(a, Action::WslOn(true)))
                .count(),
            1
        );
        keys.activate("settings.section.wsl.action.openDistro");
        keys.app.ui.applied.clear();
        keys.activate("settings.flow.addDistro.action.refresh");
        assert_eq!(
            keys.app
                .ui
                .applied
                .iter()
                .filter(|a| matches!(a, Action::LoadDistros))
                .count(),
            1
        );
    }

    #[test]
    fn long_unbroken_entity_name_is_ellipsized_and_accessible_at_both_widths() {
        crate::anchors::enable(true);
        let alias = "long_unbroken_alias_".repeat(16);
        for min in [false, true] {
            let mut keys = Keyboard::new(SshScript::Happy);
            keys.ctx.enable_accesskit();
            let entry = keys
                .app
                .client
                .state
                .targets
                .iter_mut()
                .find(|r| r.entry.id.as_str() == "devbox")
                .unwrap();
            entry.entry.name = alias.clone().into();
            if min {
                keys.minimum_window();
            }
            keys.frame(Vec::new());
            let anchors = crate::anchors::snapshot(&keys.ctx);
            let row = anchors["settings.row.ssh:devbox"];
            assert_eq!(row.visual.height(), row::TWO);
            assert!(keys.accesskit.iter().any(|text| text == &alias));
            assert!(keys.shapes.iter().any(|shape| {
                match &shape.shape {
                    egui::Shape::Text(text) => {
                        row.visual.contains(text.pos)
                            && text
                                .galley
                                .rows
                                .iter()
                                .any(|row| row.glyphs.last().is_some_and(|glyph| glyph.chr == '…'))
                    }
                    _ => false,
                }
            }));
        }
    }

    #[test]
    fn minimum_window_pointer_activation_through_the_ssh_steps() {
        let mut keys = Keyboard::new(SshScript::Happy);
        keys.minimum_window();
        keys.click(ADD_SSH);
        keys.click("settings.flow.form.field.host");
        keys.type_text("example-pointer.test");
        keys.click("settings.flow.form.action.probe");
        keys.click("settings.flow.confirmHost.action.confirmHost");
        keys.click("settings.flow.signIn.field.password");
        keys.type_text("fixture-password");
        assert_eq!(keys.step(), Some(Step::SignIn));
        keys.app.ui.applied.clear();
        keys.click("settings.flow.signIn.action.connect");
        assert_eq!(keys.step(), Some(Step::Ready));
        keys.click("settings.flow.ready.action.done");
        assert!(keys.focused(ADD_SSH));
        assert_eq!(
            keys.app
                .ui
                .applied
                .iter()
                .filter(|a| matches!(a,
            Action::AddTarget(_, TargetTransport::Ssh(s)) if s.host == "example-pointer.test"))
                .count(),
            1
        );
    }

    #[test]
    fn both_reveal_states_keep_password_and_passphrase_out_of_serialized_and_accessible_views() {
        crate::anchors::enable(true);
        let mut keys = Keyboard::new(SshScript::Happy);
        keys.ctx.enable_accesskit();
        keys.canaries = vec!["password-canary-Z697!", "passphrase-canary-X184!"];
        keys.enter_ssh_form();
        keys.activate("settings.flow.confirmHost.action.confirmHost");
        keys.tab_to(Id::unique("settings.flow.signIn.field.password"));
        keys.type_text(keys.canaries[0]);
        assert_eq!(
            keys.app.ui.set.ssh.as_ref().unwrap().password.expose(),
            keys.canaries[0]
        );
        for visible in [true, false] {
            keys.activate("settings.flow.signIn.action.reveal");
            assert_eq!(keys.app.ui.set.ssh.as_ref().unwrap().show, visible);
        }
        keys.activate("settings.flow.signIn.action.keyFile");
        keys.tab_to(Id::unique("settings.flow.signIn.field.passphrase"));
        keys.type_text(keys.canaries[1]);
        assert_eq!(
            keys.app.ui.set.ssh.as_ref().unwrap().passphrase.expose(),
            keys.canaries[1]
        );
        for visible in [true, false] {
            keys.activate("settings.flow.signIn.action.reveal");
            assert_eq!(
                keys.app.ui.set.ssh.as_ref().unwrap().show_passphrase,
                visible
            );
        }
        assert!(
            keys.accesskit
                .iter()
                .any(|text| text == "Passphrase (optional)")
        );
    }

    #[test]
    fn keyboard_adds_and_revokes_ssh_after_password_sign_in() {
        let mut keys = Keyboard::new(SshScript::Happy);
        keys.enter_new_server();
        assert_eq!(keys.step(), Some(Step::Ready));
        assert!(keys.app.ui.set.ssh.as_ref().unwrap().password.is_empty());
        assert!(keys.app.ui.applied.iter().any(|action| matches!(action,
            Action::AddTarget(name, TargetTransport::Ssh(transport))
                if name == "example-ssh" && transport.host == "example.test")));
        assert!(keys.app.ui.applied.iter().any(|action| matches!(action,
            Action::SetRecord(target, SetupRecord::InstalledByHird { .. }) if target.as_str() == "example-ssh")));
        keys.activate("settings.flow.ready.action.revokeReady");
        assert_eq!(keys.step(), Some(Step::Ready));
        // Bare Enter on the destructive choice must not start an exchange.
        let dialog = Id::unique(("ux-dialog", "settingsTarget"));
        keys.tab_to(dialog.with("action.revokeReady"));
        keys.key(Key::Enter);
        assert_eq!(keys.step(), Some(Step::Ready));
        keys.dialog_action(ActionId::RevokeReady);
        assert_eq!(keys.step(), Some(Step::Revoked));
        assert!(keys.app.ui.applied.iter().any(|action| matches!(action,
            Action::SetRecord(target, SetupRecord::Revoked { .. }) if target.as_str() == "example-ssh")));
    }

    #[test]
    fn keyboard_retries_after_setup_cleans_up_a_failed_key() {
        let mut keys = Keyboard::new(SshScript::KeysRefused);
        keys.enter_new_server();
        assert!(matches!(
            keys.app.ui.set.ssh.as_ref().unwrap().setup.phase,
            Phase::Failed { cleaned_up: true }
        ));
        assert!(!keys.app.ui.applied.iter().any(|action| matches!(action,
            Action::AddTarget(name, _) if name == "example-ssh")));
        keys.activate("settings.flow.failed.action.tryAgain");
        assert_eq!(keys.step(), Some(Step::SignIn));
        keys.key(Key::Escape);
        assert_eq!(keys.step(), None);
        assert!(keys.app.ui.settings);
    }

    #[test]
    fn keyboard_reports_the_exact_key_when_revoke_fails_and_records_manual_removal() {
        let mut keys = Keyboard::new(SshScript::Unreachable);
        let id = TargetId::new("devbox");
        let expected = keys
            .app
            .client
            .state
            .ssh_records
            .get(&id)
            .unwrap()
            .installed()
            .unwrap()
            .line
            .clone();
        keys.activate("settings.row.ssh:devbox.action.revoke");
        keys.dialog_action(ActionId::Revoke);
        let view = flow_view(&keys.app).unwrap();
        assert_eq!(view.step, Step::CouldNotRevoke);
        assert_eq!(view.code.unwrap().text, expected);
        keys.clipboard.clear();
        keys.activate("settings.flow.couldNotRevoke.action.copy");
        assert_eq!(keys.clipboard, [expected]);
        assert_eq!(keys.calls.borrow().revocations.len(), 1);
        keys.tab_to(Id::unique(
            "settings.flow.couldNotRevoke.action.retryRevoke",
        ));
        keys.key(Key::Space);
        assert_eq!(keys.step(), Some(Step::CouldNotRevoke));
        assert_eq!(keys.calls.borrow().revocations.len(), 2);
        keys.app.ui.applied.clear();
        keys.tab_to(Id::unique(
            "settings.flow.couldNotRevoke.action.removedByHand",
        ));
        keys.key(Key::Space);
        assert!(keys.app.ui.applied.iter().any(|action| matches!(action,
            Action::SetRecord(target, SetupRecord::RemovedByHand { .. }) if target == &id)));
    }

    #[test]
    fn every_targets_action_fits_the_minimum_window_and_enabled_hits_are_unobstructed() {
        let mut keys = Keyboard::new(SshScript::Happy);
        let min = egui::Vec2::from(crate::DESKTOP_SPLIT_FIXTURE_SIZE);
        keys.app.ui.layout_size = Some(min);
        keys.app.host_windows = true;
        if let Some(hub) = &keys.app.demo {
            hub.play(hird_core::demo::Scene::WslConnections);
            hub.drain();
        }
        keys.app.apply(vec![Action::WslOn(true)]);
        keys.frame(Vec::new());
        let view = model::targets_page(&keys.app.client.state, true, None, None);
        let viewport = Rect::from_min_size(egui::Pos2::ZERO, min);
        let check = |keys: &mut Keyboard, anchor: &str, enabled| {
            let id = Id::unique(anchor);
            keys.tab_to(id);
            for _ in 0..20 {
                keys.frame(Vec::new());
            }
            let rect = keys.ctx.read_response(id).expect(anchor).rect;
            assert!(
                viewport.contains_rect(rect),
                "{anchor} outside {viewport:?}: {rect:?}"
            );
            if enabled {
                keys.pointer_hit(id);
                // Release outside so checking one control leaves the fixture intact for the next.
                keys.frame(vec![Event::PointerMoved(egui::Pos2::ZERO)]);
                keys.pointer_button(egui::Pos2::ZERO, false);
                keys.frame(Vec::new());
            }
        };
        for section in &view.sections {
            for action in &section.actions {
                check(
                    &mut keys,
                    &format!(
                        "settings.section.{}.action.{}",
                        section.id.as_str(),
                        action.id.as_str()
                    ),
                    action.enabled,
                );
            }
            for row in &section.rows {
                if row.toggle.is_some() {
                    check(&mut keys, &format!("settings.row.{}.toggle", row.id), true);
                }
                for action in &row.actions {
                    check(
                        &mut keys,
                        &format!("settings.row.{}.action.{}", row.id, action.id.as_str()),
                        action.enabled,
                    );
                }
            }
        }
        keys.activate("settings.section.wsl.action.openDistro");
        let controls = model::targets_page(
            &keys.app.client.state,
            true,
            Some(model::DistroInput {
                distro: "",
                user: "",
            }),
            None,
        )
        .add_distro
        .unwrap();
        for action in &controls.actions {
            check(
                &mut keys,
                &format!("settings.flow.addDistro.action.{}", action.id.as_str()),
                action.enabled,
            );
        }
    }

    #[test]
    fn keyboard_toggles_a_target_and_adds_a_distro_for_an_explicit_user() {
        let mut keys = Keyboard::new(SshScript::Happy);
        keys.app.host_windows = true;
        keys.app.apply(vec![Action::WslOn(true)]);
        keys.frame(Vec::new());
        let devbox = TargetId::new("devbox");
        assert!(keys.app.client.state.target(&devbox).unwrap().entry.enabled);
        keys.app.ui.applied.clear();
        keys.activate("settings.row.ssh:devbox.toggle");
        assert!(!keys.app.client.state.target(&devbox).unwrap().entry.enabled);
        assert!(keys.app.ui.applied.iter().any(|action| matches!(action,
            Action::TargetEnabled(id, false) if id.as_str() == "devbox")));
        keys.activate("settings.section.wsl.action.openDistro");
        keys.activate("settings.flow.addDistro.field.distro");
        assert_eq!(keys.app.ui.menu, Some(Menu::WslDistro));
        keys.key(Key::End);
        keys.key(Key::Enter);
        let selected = keys
            .app
            .client
            .state
            .wsl_distros
            .selected
            .clone()
            .expect("picked a distro");
        keys.tab_to(Id::unique("settings.flow.addDistro.field.user"));
        keys.type_text("deploy");
        keys.app.ui.applied.clear();
        keys.activate("settings.flow.addDistro.action.addDistro");
        assert!(keys.app.ui.applied.iter().any(|action| matches!(action,
            Action::AddTarget(_, TargetTransport::Wsl(transport))
                if transport.distro == selected && transport.user.as_deref() == Some("deploy"))));
    }
}
