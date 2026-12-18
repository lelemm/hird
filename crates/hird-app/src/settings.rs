//! Settings: a full-window page with its own navigation (Targets, Providers, Appearance,
//! Window, Advanced) and "Back to threads". No thread list, no agents panel, no composer.

use egui::{self, Margin, Rect, Response, Sense, Ui, pos2, vec2};
use hird_core::design::{control, line, row, scroll, settings as metrics, shell, space, text, Type};
use hird_core::settings::Page;
use hird_core::ssh_setup::{Revoke, RevokePhase, Secret, SetupRecord, SignInMethod, SshConn, SshSetup, SshSetupBackend};
use hird_protocol::attach::SshTransport;
use hird_protocol::{InstanceId, ModelId, TargetId};

use crate::app::{Action, HirdApp};
use crate::theme::Palette;
use crate::{ux, ux_side};

use crate::anchors::Anchor;

mod appearance;
mod auxiliary;
mod hubs;
mod preferences;
mod providers;
pub(crate) mod projects;
pub(crate) mod targets;
pub(crate) mod browsers;
pub(crate) mod tags;

pub(crate) use appearance::quiet_action as quiet_setting_action;
pub(crate) use hubs::{guard_explicit, status_message};
pub(crate) use preferences::toggle as preference_toggle;
pub(crate) use preferences::selector as setting_selector;
pub(crate) use targets::inline_plate;

/// The "Add SSH server" panel (screens 14, 22, 15, 16). It owns the password: a zeroised
/// buffer handed to the backend once, on Connect.
#[derive(Debug)]
pub(crate) struct SshPanel {
    pub setup: SshSetup,
    pub name: String,
    pub host: String,
    pub port: String,
    pub user: String,
    pub method: SignInMethod,
    pub password: Secret,
    pub show: bool,
    show_passphrase: bool,
    pub key_path: String,
    pub passphrase: Secret,
    /// Set up again an existing connection (its row's "Set up…").
    pub existing: Option<TargetId>,
    /// The result was recorded (target added, record stored).
    pub recorded: bool,
    key_picker: Option<std::sync::mpsc::Receiver<Option<std::path::PathBuf>>>,
}

impl SshPanel {
    pub(crate) fn new(now: i64, existing: Option<(TargetId, &SshTransport, &str)>) -> Self {
        let user_default = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default();
        let (name, host, port, user, id) = match existing {
            Some((id, t, name)) => (
                name.to_owned(),
                t.host.clone(),
                t.port.unwrap_or(22).to_string(),
                t.user.clone().unwrap_or(user_default),
                Some(id),
            ),
            None => (String::new(), String::new(), "22".to_owned(), user_default, None),
        };
        let conn = SshConn { name: name.clone(), host: host.clone(), port: 22, user: user.clone() };
        Self {
            setup: SshSetup::new(conn, now).in_zone(now, crate::app::host_zone()),
            name,
            host,
            port,
            user,
            method: SignInMethod::Password,
            password: Secret::new(),
            show: false,
            show_passphrase: false,
            key_path: String::new(),
            passphrase: Secret::new(),
            existing: id,
            recorded: false,
            key_picker: None,
        }
    }

    pub(crate) fn conn(&self) -> SshConn {
        let name = if self.name.trim().is_empty() { self.host.trim().to_owned() } else { self.name.trim().to_owned() };
        SshConn { name, host: self.host.trim().to_owned(), port: self.port.trim().parse().unwrap_or(22), user: self.user.trim().to_owned() }
    }
}

/// A revoke in progress (screen 16).
#[derive(Debug)]
pub(crate) struct RevokePanel {
    pub target: TargetId,
    pub revoke: Revoke,
}

/// The settings pages' own state.
#[derive(Debug, Default)]
pub(crate) struct SettingsUi {
    pub ssh: Option<SshPanel>,
    ssh_opener: Option<egui::Id>,
    pub revoke: Option<RevokePanel>,
    /// The Add machine flow's draft (name, user, sign-in method and the zeroised secrets). The
    /// flow itself is the client's (`state.tailnet.add`).
    pub tailnet_draft: Option<SshPanel>,
    /// Android: Use Tailscale was pressed on this SSH target; its confirmation is shown inline.
    #[allow(dead_code, reason = "used by the Android controller")]
    pub tailnet_confirm: Option<TargetId>,
    /// The phone's read-only Move to Tailscale run page is open (from its card).
    pub tailnet_run_open: bool,
    /// Remove was pressed on a connection HIRD set up: offer Revoke first.
    #[allow(dead_code, reason = "used by the Android controller")]
    pub remove_confirm: Option<TargetId>,
    target_confirmation: Option<targets::PendingConfirmation>,
    ssh_import: Option<std::sync::mpsc::Receiver<Vec<String>>>,
    pub providers_target: Option<TargetId>,
    pub add_kind: Option<hird_protocol::ProviderKind>,
    pub(crate) providers_add_open: bool,
    pub(crate) hub_add_open: bool,
    #[cfg(feature = "hub")]
    pub(crate) retire_hub_key: Option<String>,
    pub(crate) clear_cache_confirm: bool,
    pub add_name: String,
    pub add_socket: String,
    /// The Add form's harness home (P300).
    pub add_home: String,
    pub edit: Option<(TargetId, InstanceId, String, String)>,
    /// An instance's harness home being edited (P300).
    pub home_edit: Option<(TargetId, InstanceId, String)>,
    /// The code a sign-in page showed, being pasted (P633). A secret: dropped once sent or
    /// when the sign-in no longer waits for it.
    pub sign_in_code: std::collections::HashMap<(TargetId, InstanceId), crate::app::SecretCode>,
    pub model_guidance_panel: Option<(TargetId, InstanceId)>,
    pub model_guidance_edit: Option<ModelGuidanceEdit>,
    /// Settings → Targets → **Defaults…** in progress (target-default-tier).
    pub target_defaults: Option<hird_core::target_defaults::Plate>,
    pub wsl_add_open: bool,
    pub wsl_distro: String,
    pub wsl_user: String,
    pub diag_target: Option<TargetId>,
    pub ssh_config_hosts: Option<Vec<String>>,
    /// Records the setup and revoke flows produced, to store.
    pub records: Vec<(TargetId, SetupRecord)>,
    /// Settings → Keyboard: recording a chord, and a conflict to resolve.
    pub keys: crate::keyboard::KeysUi,
}

#[derive(Debug)]
pub(crate) struct ModelGuidanceEdit {
    pub target: TargetId,
    pub instance: InstanceId,
    pub model: ModelId,
    pub specific: ModelId,
    pub text: String,
}

impl ModelGuidanceEdit {
    pub(crate) fn new(target: &TargetId, instance: &InstanceId, model: &hird_core::settings::ModelGuidanceRow) -> Self {
        Self { target: target.clone(), instance: instance.clone(), model: model.id.clone(), specific: model.specific.clone(),
            text: model.best_use.as_ref().map_or_else(String::new, |hint| hint.summary.clone()) }
    }

    pub(crate) fn matches(&self, target: &TargetId, instance: &InstanceId, model: &hird_core::settings::ModelGuidanceRow) -> bool {
        &self.target == target && &self.instance == instance && self.model == model.id && self.specific == model.specific
    }
}

pub(crate) fn valid_model_guidance(text: &str) -> bool {
    !text.trim().is_empty()
}

/// The Settings dialogs present on the current surface, before it handles keyboard input.
pub(crate) fn requested_dialogs(app: &HirdApp) -> impl Iterator<Item = String> {
    use crate::app::Surface;
    let ui = &app.ui;
    let surface = app.surface();
    let page = (surface == Surface::Settings).then_some(ui.settings_page);
    let mut dialogs = Vec::new();
    if page == Some(Page::Projects) {
        dialogs.extend(projects::requested_dialog(app));
    }
    if page == Some(Page::Keyboard) && ui.set.keys.conflict.is_some() {
        dialogs.push("keyboardConflict");
    }
    if page == Some(Page::Providers) && app.client.state.home_confirm.is_some() {
        dialogs.push("providerHome");
    }
    if page == Some(Page::Providers) && app.client.state.maintain_confirm.is_some() {
        dialogs.push(hird_core::settings::maintenance::CONFIRM_DIALOG);
    }
    if page == Some(Page::Skills) && app.catalog_settings.confirming_removal() {
        dialogs.push("removeSkill");
    }
    if page == Some(Page::Advanced) && ui.set.clear_cache_confirm {
        dialogs.push("clearCache");
    }
    #[cfg(feature = "hub")]
    {
        if page == Some(Page::Hubs) {
            if ui.hub_remove_confirm.is_some() {
                dialogs.push("hubRemoveSaved");
            }
            if app.remove_local_view().is_some() {
                dialogs.push("retireHub");
            }
        }
        if page == Some(Page::Advanced) && ui.transfer_confirm.is_some() {
            dialogs.push("hubTransfer");
        }
        if (matches!(page, Some(Page::About | Page::Advanced)) || surface == Surface::Outdated)
            && ui.pc_update_confirm.is_some() {
            dialogs.push("hubUpdatePc");
        }
        if (matches!(page, Some(Page::Hubs | Page::Advanced)) || surface == Surface::Shell)
            && ui.reclaim_confirm.is_some() {
            dialogs.push("hubReclaim");
        }
    }
    dialogs.into_iter().map(str::to_owned)
}

impl SettingsUi {
    /// Whether a target confirmation (its dialog) is pending.
    pub(crate) fn confirming(&self) -> bool {
        self.target_confirmation.is_some()
    }

    /// Apply what the SSH backend reported. Returns whether anything changed.
    pub(crate) fn pump_ssh(&mut self, backend: &mut dyn SshSetupBackend) -> bool {
        let mut any = false;
        if let Some(s) = &mut self.ssh {
            any |= s.setup.pump(backend);
        }
        if let Some(r) = &mut self.revoke {
            let was_working = r.revoke.phase == RevokePhase::Working;
            if let Some(rec) = r.revoke.pump(backend) {
                self.records.push((r.target.clone(), rec));
                any = true;
            }
            any |= was_working && r.revoke.phase != RevokePhase::Working;
        }
        any
    }
}

fn page_selector(ui: &mut Ui, app: &mut HirdApp, rect: Rect) -> Option<Page> {
    use crate::app::Menu;
    let id = "settings.page-selector";
    let response = crate::ux::interact(ui, rect, egui::Id::unique(id), Sense::click());
    let page = app.ui.settings_page;
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Settings page");
        info.current_text_value = Some(page.label().to_owned());
        info
    });
    if response.clicked() {
        app.ui.toggle_menu(Menu::SettingsPages);
    }
    let mut open = app.ui.menu == Some(Menu::SettingsPages);
    if open && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        response.request_focus();
        open = false;
    }
    let mut state = ux_side::state(&response, id);
    state.open |= open;
    let p = app.p;
    ux::paint_selector_plate(ui.painter(), &p, rect, hird_core::design::sheet::SelectorStyle::S1, state);
    let field = rect.shrink2(vec2(row::PAD_X, 0.0));
    let label = single_line(ui, field, hird_core::settings::PAGE_SELECTOR_LABEL, text::UI, p.text2, false);
    let value = single_line(ui, field.with_min_x(label.right() + space::S), page.label(), text::UI, p.text, false);
    ux_side::record_visible(ui, id, Anchor { visual: rect, hit: Some(rect), text: Some(label.union(value)) });
    let mut picked = None;
    if open {
        let mut entries = vec![ux_side::Entry::Scope("settings.pages".into())];
        entries.extend(Page::ALL.into_iter().map(|entry| {
            ux_side::Entry::Item(ux_side::MenuRow::new(entry.label()).checked(entry == page)
                .id(format!("settings.pages.{}", entry.label().to_ascii_lowercase())))
        }));
        picked = ux_side::selector_menu(ui, &p, &response, &entries, ux_side::AnchorEdge::Left, &mut open)
            .and_then(|index| Page::ALL.get(index.checked_sub(1)?).copied());
        if picked.is_some() {
            response.request_focus();
            open = false;
        }
    }
    if !open && app.ui.menu == Some(Menu::SettingsPages) {
        app.ui.menu = None;
    }
    picked
}

pub(crate) fn show(ui: &mut egui::Ui, full: egui::Rect, body_top: f32, title_right: f32, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let p = app.p;
    crate::anchors::region(ui.ctx(), "settings", full);
    for (t, r) in std::mem::take(&mut app.ui.set.records) {
        actions.push(Action::SetRecord(t, r));
    }
    ui.painter().rect_filled(full, 0.0, p.bg);
    let compact = hird_core::shell_layout::one_view(full.width());
    let nav = full.with_max_x(full.left() + if compact { 0.0 } else { metrics::NAV_WIDTH });
    if !compact {
        ui.painter().rect_filled(nav, 0.0, p.panel);
        ui.painter().vline(nav.right(), full.y_range(), egui::Stroke::new(line::HAIRLINE, p.border));
        if app.ui.menu == Some(crate::app::Menu::SettingsPages) {
            app.ui.menu = None;
        }
    }

    let inset = metrics::NAV_CONTENT_EDGE - row::PAD_X;
    let caption_room = title_right - full.left() - inset;
    let back_below = compact && caption_room < row::ICON_HIT;
    let back_y = if back_below { body_top + space::XS } else { full.top() + (shell::TITLEBAR - control::HEIGHT) / 2.0 };
    let back_width = metrics::NAV_WIDTH - 2.0 * inset;
    let width = if compact {
        back_width.min(if back_below { full.width() - 2.0 * inset } else { caption_room })
    } else {
        back_width
    };
    let back = Rect::from_min_size(pos2(full.left() + inset, back_y), vec2(width, control::HEIGHT));
    let back_id = "settings.back";
    let back_response = crate::ux::interact(ui, back, ui.make_persistent_id(back_id), egui::Sense::click());
    back_response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Back to threads"));
    let back_state = ux_side::state(&back_response, back_id);
    ux::row_back(ui.painter(), &p, back, back_state);
    let label = if width >= back_width {
        let anatomy = ux::anatomy(back, true, 0);
        ux::glyph(ui.painter(), anatomy.lead.center(), row::ICON, hird_core::design::icon::BACK, p.text);
        let label = ux_side::put(ui.painter(), ux_side::galley(ui, "Back to threads", ux::font(text::UI), p.text),
            anatomy.text_x, back.top(), back.height(), p.text);
        ux_side::put(ui.painter(), ux_side::galley(ui, "Esc", ux::font(text::CAPTION), p.text2),
            label.right() + space::S, back.top(), back.height(), p.text2);
        Some(label)
    } else {
        ux::glyph(ui.painter(), back.center(), row::ICON, hird_core::design::icon::BACK, p.text);
        back_response.clone().on_hover_text("Back to threads");
        None
    };
    ux::row_front(ui.painter(), &p, back, back_state);
    crate::anchors::record(ui.ctx(), back_id, ux::Painted { visual: back, hit: back, text: label });
    if back_response.clicked() {
        actions.push(Action::Settings(false));
    }

    let mut content_top = body_top;
    if compact {
        let top = body_top.max(back.bottom()) + space::S;
        let map = hird_core::attention::AttentionMap::compute(&app.client.state);
        let needs = hird_core::sidebar::needs_you(&app.client.state, &map, app.now()).len();
        let needs_width = if needs > 0 { ux_side::needs_width(ui, needs) } else { 0.0 };
        let room = full.width() - 2.0 * space::XL;
        let alongside = needs > 0 && room >= needs_width + space::S + hird_core::design::menu::SELECTOR_MIN;
        let width = (if alongside { room - needs_width - space::S } else { room }).min(metrics::NAV_WIDTH);
        let rect = egui::Rect::from_min_size(pos2(full.left() + space::XL, top), vec2(width, control::HEIGHT));
        if let Some(page) = page_selector(ui, app, rect) {
            actions.push(Action::SettingsPage(page));
        }
        content_top = rect.bottom();
        if needs > 0 {
            let origin = if alongside { rect.right_top() + vec2(space::S, 0.0) }
                else { rect.left_bottom() + vec2(0.0, space::S) };
            let target = Rect::from_min_size(origin, vec2(needs_width.min(room), control::HEIGHT));
            crate::sidebar::needs_button(ui, app, target, needs, "settings.needs", actions);
            content_top = content_top.max(target.bottom());
        }
    } else {
        let nav_content = egui::Rect::from_min_max(pos2(nav.left() + inset, body_top + space::S), nav.max - vec2(inset, space::S));
        ui.scope_builder(egui::UiBuilder::new().max_rect(nav_content).id_salt("settings-nav"), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical().animated(false).auto_shrink([false, false]).show(ui, |ui| {
                for page in Page::ALL {
                    let id = format!("settings.nav.{}", page.label().to_ascii_lowercase());
                    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), row::ONE), egui::Sense::hover());
                    let response = crate::ux::interact(ui, rect, ui.make_persistent_id(&id), egui::Sense::click());
                    let selected = page == app.ui.settings_page;
                    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, page.label()));
                    let mut state = ux_side::state(&response, &id);
                    state.selected = selected;
                    let painted = ux::line_row(ui, &p, rect, state, &ux::LineRow { lead: ux::Lead::None,
                        label: page.label(), trailing: None, depth: 0 });
                    ux_side::record_visible(ui, id, painted);
                    if response.clicked() {
                        actions.push(Action::SettingsPage(page));
                    }
                }
            });
        });
    }
    let content = egui::Rect::from_min_max(pos2(nav.right(), content_top.min(full.bottom())), full.max);
    let body = content.with_max_x(content.right() - scroll::GUTTER);
    let shown = ui.scope_builder(egui::UiBuilder::new().max_rect(body).id_salt("settings-content"), |ui| {
        if compact {
            ui.set_clip_rect(body.intersect(ui.clip_rect()));
        }
        let mut area = egui::ScrollArea::vertical()
            .id_salt(("settings-scroll", app.ui.settings_page as u8))
            .animated(false)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .auto_shrink([false, false]);
        if let Some(offset) = ux_side::take_scroll(ui.ctx(), "settings.scroll") {
            area = area.vertical_scroll_offset(offset);
        }
        area.show(ui, |ui| {
            let padding = Margin { right: (space::XL - scroll::GUTTER) as i8, ..Margin::same(space::XL as i8) };
            egui::Frame::NONE.inner_margin(padding).show(ui, |ui| {
                let width = shell::COLUMN_MAX.min(ui.available_width());
                ui.set_max_width(width);
                ui.set_min_width(width);
                match app.ui.settings_page {
                    Page::Targets => targets::show(ui, app, actions),
                    Page::Browsers => browsers::show(ui, app),
                    Page::Projects => projects::show(ui, app, actions),
                    Page::Providers => providers::show(ui, app, actions),
                    Page::Skills => crate::catalog_settings::show(ui, app),
                    Page::Tags => tags::show(ui, app),
                    Page::Appearance => appearance::show(ui, app, actions),
                    Page::Window => preferences::window(ui, app),
                    Page::Android => auxiliary::android(ui, app),
                    Page::Keyboard => crate::keyboard::page(ui, app),
                    Page::Terminal => preferences::terminal(ui, app),
                    Page::Approvals => preferences::approvals(ui, app),
                    Page::Notifications => preferences::notifications(ui, app),
                    Page::Hubs => hubs_page(ui, app, actions),
                    Page::Advanced => auxiliary::advanced(ui, app, actions),
                    Page::About => auxiliary::about(ui, app, actions),
                }
            });
        })
    }).inner;
    ux_side::scrollbar(ui, &p, content, &shown, "settings.scroll");
    let busy = app.ui.set.target_confirmation.is_some() || app.ui.menu.is_some()
        || app.ui.set.keys.conflict.is_some() || app.ui.commander.is_some() || crate::ux_dialog::any_open(ui.ctx());
    if !busy && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        actions.push(Action::Settings(false));
    }
}

pub(crate) fn heading(ui: &mut Ui, p: &Palette, value: &str, font: Type, id: &str) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, font.line), Sense::hover());
    let painted = single_line(ui, rect, value, font, p.text, false);
    ux_side::record_visible(
        ui,
        id,
        Anchor {
            visual: rect,
            hit: None,
            text: Some(painted),
        },
    );
}

pub(crate) fn single_line(
    ui: &Ui,
    rect: Rect,
    value: &str,
    font: Type,
    color: egui::Color32,
    right: bool,
) -> Rect {
    let line = ux_side::elided(ui, value, &ux::font(font), color, rect.width().max(1.0));
    if right {
        ux_side::put_right(
            ui.painter(),
            line,
            rect.right(),
            rect.top(),
            rect.height(),
            color,
        )
    } else {
        ux_side::put(
            ui.painter(),
            line,
            rect.left(),
            rect.top(),
            rect.height(),
            color,
        )
    }
}

pub(crate) fn caption_paragraph(ui: &mut Ui, p: &Palette, value: &str) -> Response {
    let font = text::CAPTION_PARAGRAPH;
    ui.add(egui::Label::new(egui::RichText::new(value).font(ux::font(font))
        .line_height(Some(font.line)).color(p.text2)).wrap())
}

pub(crate) fn paragraph(ui: &mut Ui, p: &Palette, value: &str, font: Type) -> Response {
    ui.add(
        egui::Label::new(egui::RichText::new(value).font(ux::font(font)).color(
            if font == text::CAPTION {
                p.text2
            } else {
                p.text
            },
        ))
        .wrap(),
    )
}

pub(crate) fn tip(ui: &Ui, p: &Palette, response: &Response, id: &str, reason: &str, show: bool) {
    if !ui.clip_rect().intersects(response.rect) {
        return;
    }
    if show {
        egui::Tooltip::always_open(
            ui.ctx().clone(),
            ui.layer_id(),
            ui.make_persistent_id((id, "reason")),
            response.rect,
        )
        .show(|ui| {
            let response = paragraph(ui, p, reason, text::CAPTION);
            ux_side::record_visible(
                ui,
                format!("{id}.reason"),
                Anchor {
                    visual: response.rect,
                    hit: None,
                    text: Some(response.rect),
                },
            );
        });
    } else {
        response.clone().on_hover_text(reason);
    }
}

/// Host aliases in `~/.ssh/config` (no wildcards), to pre-fill the form.
fn read_ssh_config_hosts() -> Vec<String> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    let Some(text) = home.and_then(|h| std::fs::read_to_string(std::path::Path::new(&h).join(".ssh").join("config")).ok()) else { return Vec::new() };
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default();
        let mut parts = line.split_whitespace();
        if parts.next().is_some_and(|key| key.eq_ignore_ascii_case("host")) {
            for host in parts {
                if !host.contains(['*', '?', '!']) && !out.iter().any(|seen| seen == host) {
                    out.push(host.to_owned());
                }
            }
        }
    }
    out
}

pub(crate) fn release_status(app: &HirdApp) -> Option<String> {
    if app.updater.refreshing {
        Some("Checking for a release…".into())
    } else {
        app.updater.last_checked.map(|at| {
            let secs = chrono::DateTime::<chrono::Utc>::from(at).timestamp();
            format!("Last checked {} {}", hird_core::time::date_in(secs, app.zone), hird_core::time::clock_in(secs, app.zone))
        })
    }
}

// ── Android: the Android client over Tailscale (P377) ──────────────────────────────────

// ── Hubs (P412) and moving the hub (docs/15-hub-transfer.md) ────────────────────────────

/// **Start the hub here again**, with its confirmation, when the hub moved away and does not
/// answer.
#[cfg(feature = "hub")]
pub(crate) fn reclaim_offer(ui: &mut egui::Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
    use hird_core::settings::hubs::{Confirmation, LifecycleAction};
    let p = app.p;
    let Some(line) = app.reclaim_line() else {
        app.ui.reclaim_confirm = None;
        return;
    };
    let key = app.hub_rows().into_iter().find(|hub| hub.selected).map(|hub| hub.key);
    let disabled = app.hub_change_unavailable()
        .or(key.is_none().then_some("The hub is no longer selected."));
    ui.add_space(space::L);
    let (clicked, _) = hubs::action_row(
        ui, &p, "reclaimHub", "Hub moved", Some(&line),
        Some(("Start the hub here again", disabled, LifecycleAction::OpenConfirmation.explicit())),
    );
    if clicked {
        app.ui.reclaim_confirm = key.clone();
        ui.ctx().request_repaint();
        return;
    }
    if app.ui.reclaim_confirm.is_none() {
        return;
    }
    if app.ui.reclaim_confirm != key || disabled.is_some() {
        app.ui.reclaim_confirm = None;
        return;
    }
    if let Some(accepted) = hubs::confirm(ui, &p, Confirmation::Reclaim, "Start the hub here again?", app.reclaim_confirm_text()) {
        app.ui.reclaim_confirm = None;
        if accepted {
            actions.push(Action::ReclaimHub);
        }
    }
}

/// The hub in this PC's WSL could not be brought to this build (P423): why, and **Retry**.
#[cfg(feature = "hub")]
pub(crate) fn wsl_update_offer(ui: &mut egui::Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
    use hird_core::settings::hubs::LifecycleAction;
    let p = app.p;
    let Some(line) = app.wsl_update_line().filter(|_| app.wsl_update_failed()) else { return };
    if hubs::action_row(ui, &p, "wslUpdate", "WSL hub update", None,
        Some(("Retry", None, LifecycleAction::RetryHub.explicit()))).0
    {
        actions.push(Action::RetryHub);
    }
    hubs::status(ui, &p, &line, true);
}

/// Settings → Advanced → Hub → **Update HIRD on <pc>** (P453): the hub on another computer
/// is older than this window.
#[cfg(feature = "hub")]
pub(crate) fn pc_update_section(ui: &mut egui::Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
    use hird_core::settings::hubs::{Confirmation, LifecycleAction};
    let p = app.p;
    let Some(view) = app.pc_update_view() else {
        app.ui.pc_update_confirm = None;
        return;
    };
    let eligible = app.pc_update_identity();
    let identity = eligible.ok().map(str::to_owned);
    let disabled = eligible.err();
    ui.add_space(space::L);
    let (clicked, _) = hubs::action_row(
        ui, &p, "hubPcUpdate", "Remote PC update", Some(&view.detail),
        view.button.as_deref().map(|label| (label, disabled, LifecycleAction::OpenConfirmation.explicit())),
    );
    if let Some(status) = &view.status {
        hubs::status(ui, &p, status, view.failed);
    }
    if let Some(percent) = view.percent {
        progress_meter(ui, &p, percent);
    }
    if clicked {
        app.ui.pc_update_confirm = identity.clone();
        ui.ctx().request_repaint();
        return;
    }
    if app.ui.pc_update_confirm.is_none() {
        return;
    }
    if app.ui.pc_update_confirm != identity || view.button.is_none() || disabled.is_some() {
        app.ui.pc_update_confirm = None;
        return;
    }
    if let Some(accepted) = hubs::confirm(ui, &p, Confirmation::UpdatePc, view.confirm.0, view.confirm.1) {
        app.ui.pc_update_confirm = None;
        if accepted {
            actions.push(Action::UpdatePc);
        }
    }
}

fn progress_meter(ui: &mut Ui, p: &Palette, percent: f64) {
    let rect = hubs::bounds(ui, space::XS);
    let radius = space::XS / 2.0;
    ui.painter().rect_filled(rect, radius, p.pressed);
    ui.painter().rect_filled(rect.with_max_x(rect.left() + rect.width() * (percent.clamp(0.0, 100.0) as f32 / 100.0)), radius, p.primary);
}

/// Settings → Advanced → Hub → Transfer hub to….
#[cfg(feature = "hub")]
fn transfer_section(ui: &mut egui::Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
    use hird_core::settings::hubs::{self as model, LifecycleAction};
    use hird_core::settings::preferences::SettingId;

    let p = app.p;
    let view = app.transfer_view();
    let existing_confirm = app.ui.transfer_confirm.clone();
    ui.add_space(space::XL);
    if hubs::header(ui, &p, "transfer", model::TRANSFER_TITLE, Some(("settings.section.transfer.action.refresh", model::TRANSFER_REFRESH, None))) {
        actions.push(Action::TransferCandidates);
    }
    paragraph(ui, &p, model::TRANSFER_DESCRIPTION, text::CAPTION);
    match view.destination() {
        Err(message) => hubs::status(ui, &p, message, false),
        Ok(choice) => {
            let rect = hubs::bounds(ui, row::ONE);
            hubs::label(ui, &p, rect.with_max_x(rect.right() - metrics::CHOICE_MAX - space::L), "settings.row.transferTarget", model::TRANSFER_DESTINATION, None);
            if let Some(target) = setting_selector(ui, app, SettingId::TransferTarget, model::TRANSFER_DESTINATION, &choice, rect.right(), rect.center().y, None) {
                actions.push(Action::TransferTarget(TargetId::new(target)));
                app.ui.transfer_confirm = None;
            }
            let (clicked, _) = hubs::action_row(ui, &p, "transferStart", model::TRANSFER_START_LABEL, None,
                Some((model::TRANSFER_START, view.start_reason(), LifecycleAction::OpenConfirmation.explicit())));
            if clicked {
                app.ui.transfer_confirm = view.picked.clone();
                ui.ctx().request_repaint();
            }
        }
    }
    if existing_confirm.is_some() && app.ui.transfer_confirm == existing_confirm {
        if let Some(dialog) = view.confirmation(app.ui.transfer_confirm.as_ref()) {
            if let Some(accepted) = hubs::show_confirmation(ui, &p, &dialog) {
                app.ui.transfer_confirm = None;
                if accepted {
                    actions.push(Action::TransferStart);
                }
            }
        } else {
            app.ui.transfer_confirm = None;
        }
    }
    if let Some(progress) = &view.progress {
        ui.add_space(space::S);
        hubs::status(ui, &p, &progress.label, progress.failed);
        if progress.confirm_routes {
            let (accept, _) = hubs::action_row(ui, &p, "transferRoutes", "Review the routes to disable", None, Some(("Transfer and disable listed targets", None, LifecycleAction::ConfirmTransferRoutes.explicit())));
            let (cancel, _) = hubs::action_row(ui, &p, "transferCancel", "Keep the hub here", None, Some(("Cancel transfer", None, LifecycleAction::CancelTransfer.explicit())));
            if accept || cancel {
                actions.push(Action::TransferConfirmRoutes(accept && !cancel));
            }
        } else if progress.running && let Some(percent) = progress.percent {
            progress_meter(ui, &p, percent);
        }
        if let Some(message) = &progress.message {
            hubs::status(ui, &p, message, progress.failed);
        }
    }
    if let Some(tailnet) = &view.tailnet {
        tailnet_group(ui, app, tailnet);
    }
}

/// **Other machines on your tailnet** (P632): each machine's action opens **Add an SSH
/// connection** with it filled in; nothing is contacted until Setup.
#[cfg(feature = "hub")]
fn tailnet_group(ui: &mut egui::Ui, app: &mut HirdApp, view: &hird_core::settings::hubs::TailnetView) {
    use hird_core::settings::hubs as model;

    let p = app.p;
    ui.add_space(space::L);
    hubs::action_row(ui, &p, "tailnetMachines", model::TAILNET_TITLE, Some(model::TAILNET_DESCRIPTION), None);
    if let Some(line) = &view.line {
        hubs::status(ui, &p, line, false);
    }
    let busy = targets::ssh_busy(app).then_some(crate::app::hub_views::TAILNET_BUSY);
    for (index, machine) in view.machines.iter().enumerate() {
        let (clicked, _) = hubs::action_row(ui, &p, &format!("tailnetMachine.{index}"), &machine.name, Some(&machine.caption),
            Some((model::TAILNET_ADD, busy, false)));
        // The machine comes from the same answer and the button is off while a setup runs, so
        // opening the form cannot fail here.
        if clicked && app.open_tailnet_machine(&machine.host).is_ok() {
            ui.ctx().request_repaint();
        }
    }
}

/// Settings → Hubs: the saved hubs, switch, retry, remove, add.
fn hubs_page(ui: &mut egui::Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
    #[cfg(feature = "hub")]
    hubs::show(ui, app, actions);
    #[cfg(not(feature = "hub"))]
    {
        let _ = actions;
        heading(ui, &app.p, "Hubs", text::TITLE, "settings.title");
        ui.add_space(space::XL);
        paragraph(ui, &app.p, "Hubs are kept by the app on this device.", text::CAPTION);
    }
}

/// Project the release's saved-hub choices into stable IDs for the egui confirmation.
#[cfg(feature = "hub")]
fn remove_local_settings_view(app: &HirdApp) -> Option<hird_core::settings::hubs::RemoveLocalView> {
    use hird_core::settings::hubs::{RemoveLocalView, RetireDestination};
    let source = app.remove_local_view()?;
    let saved = &app.desk_hubs.as_ref()?.saved.hubs;
    let switch_choices: Vec<_> = source.switch_choices.into_iter().filter_map(|(index, name)| {
        saved.get(index).map(|hub| RetireDestination { key: hub.key(), name })
    }).collect();
    let switch_to = app.ui.set.retire_hub_key.clone()
        .or_else(|| source.switch_to.and_then(|index| saved.get(index)).map(|hub| hub.key()));
    let mut blocked = source.blocked;
    if source.switch_needed && switch_to.as_ref().is_some_and(|key| !switch_choices.iter().any(|choice| &choice.key == key)) {
        blocked = Some("The selected hub was removed. Choose a saved hub to continue.".into());
    }
    Some(RemoveLocalView { title: source.title, text: source.text, switch_choices, switch_needed: source.switch_needed, switch_to, blocked })
}

/// Settings → Hubs → Remove This PC: what happens, the hub to switch to first, Remove.
#[cfg(feature = "hub")]
fn remove_local_panel(ui: &mut egui::Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let Some(view) = remove_local_settings_view(app) else {
        app.ui.set.retire_hub_key = None;
        return;
    };
    app.ui.set.retire_hub_key.clone_from(&view.switch_to);
    for event in crate::ux_dialog::show(ui.ctx(), &app.p, &view.dialog()) {
        use crate::ux_dialog::Event;
        match event {
            Event::Choose(field, id) if field == "destination" => app.ui.set.retire_hub_key = Some(id),
            Event::Action(action) if action == "confirm" && view.blocked.is_none() => {
                if let Some(key) = &app.ui.set.retire_hub_key {
                    let Some(index) = app.desk_hubs.as_ref().and_then(|d| d.saved.hubs.iter().position(|h| h.key() == *key)) else { continue };
                    actions.push(Action::RemoveLocalSwitch(index));
                }
                actions.push(Action::RemoveLocalConfirm);
            }
            Event::Action(action) if action == "cancel" => actions.push(Action::RemoveLocalCancel),
            _ => {}
        }
    }
}
