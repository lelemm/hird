//! First run (screen 07), and the page shown when this window is older than the hub.

use egui::{self, Margin, RichText};
use hird_core::settings::Page;

use crate::app::{Action, HirdApp};
use crate::theme::{self, size};
use crate::widgets;

fn hub_spinner(ui: &mut egui::Ui) {
    let size = 14.0;
    if crate::display::software_gl_active(ui.ctx()) {
        let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::hover());
        crate::icons::spinner(ui.painter(), rect.center(), size, ui.visuals().strong_text_color());
    } else {
        ui.add(egui::Spinner::new().size(size));
    }
}

/// The centre of a fresh install: what HIRD is, this computer's providers, and the one next
/// step.
pub(crate) fn show(ui: &mut egui::Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
    use crate::{ux, ux_side};
    use hird_core::design::{first_run, icon, radius, space, text};
    use hird_core::design::sheet::ButtonVariant::{Primary, Quiet};
    use hird_core::first_run as copy;

    let p = app.p.on_panel();
    let v = copy::first_run(&app.client.state);
    if ui.input(|i| i.key_pressed(egui::Key::Enter)) && v.can_start && ui.memory(|m| m.focused().is_none()) && !crate::ux_dialog::any_open(ui.ctx()) {
        actions.push(Action::StartFirstThread);
    }
    let room = ui.available_width();
    let width = (room - space::L * 2.0).clamp(0.0, first_run::MAX_WIDTH);
    let columns = if width >= first_run::GRID_MIN_WIDTH { 3.0 } else { 1.0 };
    let plate_width = (width - space::L * (columns - 1.0)) / columns;
    egui::ScrollArea::vertical().id_salt("first-run").show(ui, |ui| {
        ui.add_space(space::XL);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(copy::TITLE).font(ux::font(text::TITLE)));
            ui.add_space(space::S);
            ui.label(RichText::new(copy::INTRO).font(ux::font(text::UI)).color(p.text2));
        });
        ui.add_space(space::XL);
        let layout = if columns == 3.0 { egui::Layout::left_to_right(egui::Align::Min) } else { egui::Layout::top_down(egui::Align::Min) };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space((room - width) / 2.0);
            ui.with_layout(layout, |ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::splat(space::L);
                let mut grounds = Vec::new();
                let mut plate = |key: &str, glyph: char, title: &str, body: &mut dyn FnMut(&mut egui::Ui)| {
                    let shape = ui.painter().add(egui::Shape::Noop);
                    let result = egui::Frame::NONE
                        .inner_margin(Margin::same(space::L as i8))
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width((plate_width - space::L * 2.0).max(0.0));
                                ui.spacing_mut().item_spacing.y = space::S;
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = space::S;
                                    ux::status_glyph(ui, glyph, p.text2, text::SECTION.line);
                                    ui.label(RichText::new(title).font(ux::font(text::SECTION)));
                                });
                                body(ui);
                            });
                        });
                    grounds.push((key.to_owned(), shape, result.response.rect));
                };
                let button = |ui: &mut egui::Ui, key: &str, label, variant, hint, disabled_reason: Option<&str>| {
                    let enabled = disabled_reason.is_none();
                    let b = ux::ButtonText { variant, label, hint };
                    let resp = ux::button_with_id(ui, &p, &b, enabled, Some(egui::Id::unique(("firstRun", key))));
                    ux_side::record_visible(ui, format!("firstRun.{key}"), crate::anchors::Anchor { visual: resp.rect, hit: enabled.then_some(resp.rect), text: None });
                    match disabled_reason {
                        Some(reason) => {
                            let _ = resp.on_hover_text(reason);
                            ui.label(widgets::secondary(reason, &p));
                            false
                        }
                        None => resp.clicked(),
                    }
                };
                plate("computer", icon::TERMINAL, v.name.as_deref().unwrap_or(copy::THIS_COMPUTER), &mut |ui| {
                    if v.hub_here {
                        ui.label(widgets::secondary(hird_core::settings::HUB_HERE, &p));
                    }
                    if v.checking {
                        ui.label(widgets::secondary(copy::CHECKING, &p));
                    }
                    for line in &v.providers {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = space::S;
                            ux::status_glyph(ui, if line.ready { icon::CHECK } else { icon::WARNING }, if line.ready { p.done } else { p.needs }, text::UI.line);
                            ui.label(format!("{} · {}", line.name, line.word));
                        });
                        if let Some(hint) = &line.hint {
                            widgets::rich_inline(ui, &p, hint, p.text2, text::CAPTION.size);
                        }
                    }
                    let refresh = ux::ButtonText { variant: Quiet, label: copy::REFRESH, hint: None };
                    if let Some(target) = v.target.as_ref().filter(|_| !v.providers.is_empty()) {
                        let resp = ux::button_with_id(ui, &p, &refresh, true, Some(egui::Id::unique(("firstRun", "refresh"))));
                        ux_side::record_visible(ui, "firstRun.refresh", ux::Painted::same(resp.rect));
                        if resp.on_hover_text(copy::REFRESH_HINT).clicked() {
                            actions.push(Action::RefreshProviders(target.clone(), None));
                        }
                    }
                    if button(ui, "start", copy::START, Primary, Some("Enter"), (!v.can_start).then_some(copy::NO_PROVIDER)) {
                        actions.push(Action::StartFirstThread);
                    }
                });
                plate("server", icon::GLOBE, copy::SERVER_TITLE, &mut |ui| {
                    ui.label(RichText::new(copy::SERVER_INTRO).color(p.text2).font(ux::font(text::UI)));
                    if button(ui, "addServer", copy::SERVER_ACTION, Quiet, None, None) {
                        actions.push(Action::SettingsPage(Page::Targets));
                        app.ui.set.ssh = Some(crate::settings::SshPanel::new(app.now(), None));
                    }
                });
                plate("wsl", icon::TERMINAL, copy::WSL_TITLE, &mut |ui| {
                    ui.label(RichText::new(copy::WSL_INTRO).color(p.text2).font(ux::font(text::UI)));
                    if button(ui, "enableWsl", copy::WSL_ACTION, Quiet, None, (!app.host_windows).then_some(copy::WINDOWS_ONLY)) {
                        actions.push(Action::WslOn(true));
                        actions.push(Action::SettingsPage(Page::Targets));
                    }
                });
                let bottom = grounds.iter().map(|(_, _, rect)| rect.bottom()).fold(0.0, f32::max);
                for (key, shape, rect) in grounds {
                    let rect = if columns == 3.0 { rect.with_max_y(bottom) } else { rect };
                    ui.painter().set(shape, egui::Shape::rect_filled(rect, radius::CARD, p.panel));
                    ux_side::record_visible(ui, format!("firstRun.{key}"), crate::anchors::Anchor { visual: rect, hit: None, text: None });
                }
            });
        });
        ui.add_space(space::L);
        ui.vertical_centered(|ui| {
            ui.label(widgets::secondary(copy::FOOTER, &p));
        });
        ui.add_space(space::L);
    });
}

#[cfg(feature = "hub")]
fn card<R>(ui: &mut egui::Ui, p: &crate::theme::Palette, width: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::NONE.fill(p.panel).corner_radius(6).inner_margin(Margin::same(18)).show(ui, |ui| {
        ui.vertical(|ui| {
            ui.set_width(width);
            ui.set_min_height(190.0);
            add(ui)
        }).inner
    }).inner
}

/// Where the hub runs, before any connection is made (P435): a fresh install on Windows and
/// Linux, and a window whose last hub was removed.
#[cfg(feature = "hub")]
pub(crate) fn choose_hub(ui: &mut egui::Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
    if let Some(desk) = &mut app.desk_hubs
        && let Some(offer) = &mut desk.yaac_restore
    {
        ui.add_space(24.0);
        let complete = ui.vertical_centered(|ui| offer.show(ui, &desk.local)).inner;
        if complete {
            app.desk_hubs = Some(crate::app::DeskHubs::new(desk.local.clone()));
            app.attach_selected_hub();
            return;
        }
        if offer.copying() {
            return;
        }
        ui.add_space(12.0);
    }
    use crate::app::local_choice::copy;
    let p = app.p;
    let avail = ui.available_size();
    let card_w = ((avail.x - 120.0) / 2.0).clamp(240.0, 360.0);
    let total_w = card_w * 2.0 + 16.0 + 2.0 * 36.0;
    ui.add_space((avail.y * 0.14).max(24.0));
    ui.vertical_centered(|ui| {
        ui.set_max_width(total_w.min(avail.x));
        ui.label(RichText::new(copy::TITLE).font(theme::bold(26.0)));
        ui.add_space(6.0);
        ui.label(RichText::new(copy::INTRO).font(theme::ui(size::PROSE)).color(p.text2));
    });
    ui.add_space(26.0);
    let busy = app.local_hub_busy();
    let trying = app.hub_trying();
    ui.horizontal(|ui| {
        ui.add_space(((avail.x - total_w) / 2.0).max(0.0));
        ui.spacing_mut().item_spacing.x = 16.0;
        ui.style_mut().spacing.item_spacing.y = 6.0;
        card(ui, &p, card_w, |ui| {
            ui.label(RichText::new(copy::HERE).font(theme::bold(size::SECTION)));
            ui.add_space(6.0);
            ui.label(RichText::new(copy::HERE_DETAIL).color(p.text2));
            ui.label(widgets::secondary(copy::HERE_HINT, &p));
            ui.add_space(12.0);
            if let Some(line) = busy {
                ui.horizontal(|ui| {
                    hub_spinner(ui);
                    ui.label(widgets::secondary(line, &p));
                });
            } else if widgets::primary(ui, &p, copy::HERE_BUTTON, None).clicked() {
                actions.push(Action::UseThisComputer);
            }
            if let Some(e) = app.local_hub_error() {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = hird_core::design::space::S;
                    crate::ux::status_glyph(ui, hird_core::design::icon::ERROR, p.failed, hird_core::design::text::CAPTION.line);
                    ui.label(widgets::secondary(e, &p));
                });
            }
        });
        card(ui, &p, card_w, |ui| {
            ui.label(RichText::new(copy::ELSEWHERE).font(theme::bold(size::SECTION)));
            ui.add_space(6.0);
            ui.label(RichText::new(copy::ELSEWHERE_DETAIL).color(p.text2));
            ui.add_space(8.0);
            let (address, label) = &mut app.ui.hub_add;
            let r = widgets::field(ui, &p, address, "Tailscale name or address", card_w - 4.0, false);
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            widgets::field(ui, &p, label, "Label (optional)", card_w - 4.0, false);
            ui.label(widgets::secondary(copy::TAILSCALE, &p));
            ui.add_space(6.0);
            if let Some(line) = &trying {
                ui.horizontal(|ui| {
                    hub_spinner(ui);
                    ui.label(widgets::secondary(line.as_str(), &p));
                });
            } else if (widgets::plain(ui, &p, copy::ELSEWHERE_BUTTON, None).clicked() || enter)
                && busy.is_none()
                && !app.ui.hub_add.0.trim().is_empty()
            {
                let (address, label) = std::mem::take(&mut app.ui.hub_add);
                actions.push(Action::TryHub(address, label));
            }
            if let Some(e) = app.hub_add_error() {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = hird_core::design::space::S;
                    crate::ux::status_glyph(ui, hird_core::design::icon::ERROR, p.failed, hird_core::design::text::CAPTION.line);
                    ui.label(widgets::secondary(e, &p));
                });
            }
        });
    });
}

/// This window is older than the running hub: say so, and attach to nothing.
pub(crate) fn update_needed(
    ui: &mut egui::Ui, app: &mut HirdApp, message: &str,
    update: Option<&crate::updater::Caption>, actions: &mut Vec<Action>,
) -> Option<crate::updater::CaptionAction> {
    use crate::{updater::CaptionAction, ux, ux_side};
    use hird_core::design::{radius, space, text};
    use hird_core::design::sheet::ButtonVariant::{Primary, Quiet};
    use hird_core::first_run::{INCOMPATIBLE_HUBS, INCOMPATIBLE_RESTART, INCOMPATIBLE_TITLE};
    const MAX_WIDTH: f32 = 620.0;

    let p = app.p.on_panel();
    let mut action = None;
    let viewport = ui.max_rect();
    ui.painter().rect_filled(viewport, 0.0, app.p.bg);
    // The update surface is a compact task, not a wide settings page. Keep the text
    // readable and the controls together even on an ultrawide monitor.
    egui::ScrollArea::vertical().id_salt("update-needed").auto_shrink([false, false]).show(ui, |ui| {
        let room = ui.available_width();
        let gutter = space::L.min(room / 4.0);
        let width = (room - 2.0 * gutter).clamp(0.0, MAX_WIDTH);
        let pad = space::L.min(width / 4.0) as i8;
        ui.add_space((viewport.height() * 0.18).clamp(space::S, 120.0));
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(((room - width) / 2.0).max(0.0));
            let card = egui::Frame::NONE
                .fill(p.panel)
                .stroke(egui::Stroke::new(hird_core::design::line::HAIRLINE, p.border))
                .corner_radius(radius::CARD)
                .inner_margin(Margin::same(pad))
                .show(ui, |ui| ui.vertical(|ui| {
                    ui.set_width((width - 2.0 * f32::from(pad) - 2.0).max(0.0));
                    ui.spacing_mut().item_spacing.y = space::S;
                    ui.label(RichText::new(INCOMPATIBLE_TITLE).font(theme::bold(size::TITLE + 4.0)).color(p.text));
                    ui.add_space(space::XS);
                    ui.add(egui::Label::new(RichText::new(message).font(ux::font(text::UI)).color(p.text2)).wrap());
                    if let Some(update) = update {
                        ui.add_space(space::M);
                        ui.separator();
                        ui.add(egui::Label::new(RichText::new(&update.tooltip).font(ux::font(text::UI)).color(p.text)).wrap());
                        if update.action.is_none() {
                            let (track, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), space::XS), egui::Sense::hover());
                            ui.painter().rect_filled(track, radius::CONTROL, p.pressed);
                            ui.painter().rect_filled(track.with_max_x(track.left() + track.width() * update.progress.clamp(0.0, 1.0) as f32), radius::CONTROL, p.primary);
                        }
                    }
                    #[cfg(feature = "hub")]
                    crate::settings::pc_update_section(ui, app, actions);
                    ui.add_space(space::M);
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = space::S;
                        if let Some(update) = update && let Some(button) = update.action {
                            let label = match button {
                                CaptionAction::Download => "Download update",
                                CaptionAction::Install => INCOMPATIBLE_RESTART,
                            };
                            let b = ux::ButtonText { variant: Primary, label, hint: None };
                            let response = ux::button(ui, &p, &b, true).on_hover_text(&update.tooltip);
                            ux_side::record_visible(ui, "first.incompatible.update", ux::Painted::same(response.rect));
                            if response.clicked() { action = Some(button); }
                        }
                        let b = ux::ButtonText { variant: Quiet, label: INCOMPATIBLE_HUBS, hint: None };
                        let hubs = ux::button(ui, &p, &b, true);
                        ux_side::record_visible(ui, "first.incompatible.hubs", ux::Painted::same(hubs.rect));
                        if hubs.clicked() { actions.push(Action::SettingsPage(Page::Hubs)); }
                    });
                }));
            ux_side::record_visible(ui, "first.incompatible.card", ux::Painted::same(card.response.rect));
        });
        ui.add_space(space::L);
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::{Caption, CaptionAction};
    use egui::{Event, PointerButton, RawInput};

    #[test]
    fn update_card_is_bounded_centered_and_keeps_actions_together() {
        for (width, height) in [(360.0, 520.0), (1280.0, 720.0), (3440.0, 1440.0)] {
            let ctx = egui::Context::default();
            let mut app = crate::app::tests::demo_app(&ctx);
            let caption = Caption { tooltip: "Update HIRD (this window) to build 1017".into(),
                action: Some(CaptionAction::Download), progress: 0.0 };
            crate::anchors::enable(true);
            for _ in 0..3 {
                let mut out = ctx.run_ui(RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height))),
                    ..Default::default()
                }, |ui| {
                    update_needed(ui, &mut app, "The hub on this computer is a different HIRD build. Update either this window or the hub so they match.",
                        Some(&caption), &mut Vec::new());
                });
                out.textures_delta.clear();
            }
            let anchors = crate::anchors::snapshot(&ctx);
            let card = anchors["first.incompatible.card"].visual;
            assert!(card.width() <= 622.0, "{card:?}");
            assert!((card.center().x - width / 2.0).abs() < 16.0, "{card:?}");
            assert!(card.left() >= 0.0 && card.right() <= width);
            for control in ["first.incompatible.update", "first.incompatible.hubs"] {
                let hit = anchors.get(control).unwrap_or_else(|| panic!("{control} missing at {width} × {height}; card {card:?}")).hit.unwrap();
                assert!(card.contains_rect(hit), "{control} {hit:?} outside {card:?}");
            }
        }
    }

    #[test]
    fn shell_incompatible_window_requests_update_or_opens_hubs() {
        for control in ["update", "hubs"] {
            let ctx = egui::Context::default();
            let mut app = crate::app::tests::demo_app(&ctx);
            let caption = Caption { tooltip: "Download this build".into(), action: Some(CaptionAction::Download), progress: 0.0 };
            crate::anchors::enable(true);
            let draw = |app: &mut HirdApp, events| {
                let mut actions = Vec::new();
                let mut update = None;
                let input = RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 600.0))), events, ..Default::default() };
                let mut out = ctx.run_ui(input, |ui| {
                    update = update_needed(ui, app, "This window is older than the hub.", Some(&caption), &mut actions);
                });
                out.textures_delta.clear();
                (actions, update)
            };
            for _ in 0..2 {
                let (actions, update) = draw(&mut app, vec![]);
                assert!(actions.is_empty() && update.is_none());
            }
            let at = crate::anchors::snapshot(&ctx)[&format!("first.incompatible.{control}")].hit.unwrap().center();
            let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            draw(&mut app, vec![Event::PointerMoved(at), button(true)]);
            let (actions, update) = draw(&mut app, vec![button(false)]);
            assert!(!app.ui.settings);
            if control == "update" {
                assert!(matches!(update, Some(CaptionAction::Download)));
                assert!(actions.is_empty());
            } else {
                assert!(update.is_none());
                assert!(matches!(actions.as_slice(), [Action::SettingsPage(Page::Hubs)]));
                app.apply(actions);
                assert!(app.ui.settings);
                assert_eq!(app.ui.settings_page, Page::Hubs);
            }
        }
    }
}

/// An unreachable saved route must not leave the startup snapshot as the only surface.
#[cfg(feature = "hub")]
pub(crate) fn recover_hub(ui: &mut egui::Ui, app: &HirdApp, actions: &mut Vec<Action>) {
    let Some(detail) = app.hub_recovery() else { return };
    let disabled = app.hub_change_unavailable();
    let palette = &app.p;
    let spacing = hird_core::design::space::M;
    egui::ScrollArea::vertical().id_salt("hub-recovery").show(ui, |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(hird_core::design::space::XL);
            ui.heading("Can't connect to the hub");
            ui.add_space(spacing);
            ui.label(RichText::new(detail).color(palette.text2));
            ui.add_space(spacing);
            if ui.add_enabled(disabled.is_none(), egui::Button::new("Try again")).clicked() {
                actions.push(Action::RetryHub);
            }
            for hub in app.hub_rows().into_iter().filter(|hub| !hub.selected) {
                let label = format!("Switch to {}", hub.name);
                if ui.add_enabled(disabled.is_none(), egui::Button::new(label)).on_hover_text(hub.detail).clicked() {
                    actions.push(Action::SelectHub(hub.index));
                }
            }
            if let Some(note) = disabled {
                ui.label(RichText::new(note).color(palette.text2));
            }
            if ui.button("Manage saved hubs…").clicked() {
                actions.push(Action::SettingsPage(Page::Hubs));
            }
        });
    });
}
