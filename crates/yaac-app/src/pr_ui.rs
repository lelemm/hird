//! Pull requests in the window (D119, D120): the link in a row's meta line, its menu and its
//! `+N` list, and the Create PR modal. The link's text and state words come from the shared
//! row projection ([`yaac_core::row_view::PrItem`]) and the badge model ([`yaac_core::pr`]);
//! this module makes the link work and turns clicks into [`Action`]s.
//!
//! The link is bare: `#33290` in bold caption text, no box (the border policy); its state
//! words after it in the secondary colour (`draft · checks running`, `merged`, `+1`).

use egui::{self, Align2, Margin, Rect, RichText, Sense, Stroke, pos2, vec2};
use yaac_core::ThreadKey;
use yaac_core::pr::{AgentDraft, BadgeAction, BadgeClick, PrBadge, Prepare, badge_menu, click, describe};

use crate::app::{Action, Menu, YaacApp};
use crate::icons;
use crate::theme::{self, Palette, size};
use crate::widgets;

/// The pull request as a bare link (bold caption, no box: the border policy), drawn by the
/// row's meta line in `rect`; this makes it work. It takes focus; a click (or Enter) opens it
/// in the browser, a right-click (or Shift+F10) opens its menu — Create a new PR, Copy link —
/// and asks for the list again; while the pointer is on it, the branch's other pull requests
/// are listed under it, each clickable.
#[allow(clippy::too_many_arguments, reason = "a row's link needs the row's place")]
pub(crate) fn link(ui: &mut egui::Ui, app: &mut YaacApp, key: &ThreadKey, b: &PrBadge, rect: Rect, salt: &str, actions: &mut Vec<Action>) {
    let p = app.p;
    let id = egui::Id::unique(("pr-link", salt, key.to_string()));
    let resp = ui.interact(rect, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let st = crate::ux_side::state(&resp, &format!("pr.link.{salt}.{key}"));
    if st.hovered && b.enabled {
        ui.painter().hline(rect.x_range(), rect.bottom() - 1.0, Stroke::new(1.0, p.text));
    }
    if st.focused {
        crate::ux::focus_ring(ui.painter(), rect.expand(yaac_core::design::space::HAIR * 2.0), p.focus);
    }
    let resp = resp.on_hover_text(b.tooltip());
    if resp.clicked() && b.enabled {
        match click(b) {
            BadgeClick::Open(url) => actions.push(Action::OpenUrl(url)),
            BadgeClick::Create => actions.push(Action::OpenCreatePr(key.clone())),
            BadgeClick::Nothing => {}
        }
    }
    let shift_f10 = resp.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
    if resp.secondary_clicked() || shift_f10 {
        crate::ux_side::set_menu_anchor(ui.ctx(), crate::ux_side::opened_at(&resp));
        app.ui.menu = Some(Menu::PrBadge(key.clone()));
        actions.push(Action::PrRefresh(key.clone()));
    }
    if app.ui.menu == Some(Menu::PrBadge(key.clone())) {
        let mut open = true;
        let items = badge_menu(b);
        let entries: Vec<crate::ux_side::Entry> = items
            .iter()
            .map(|item| {
                let id = match item.action {
                    BadgeAction::Create => "pr.create",
                    BadgeAction::CopyLink => "pr.copyLink",
                };
                crate::ux_side::Entry::Item(crate::ux_side::MenuRow { disabled: !item.enabled, reason: item.reason.clone(), ..crate::ux_side::MenuRow::new(item.label).id(id) })
            })
            .chain(std::iter::once(crate::ux_side::Entry::Scope("pr.badge".into())))
            .collect();
        let mut picked = None;
        crate::ux_side::placed(crate::ux_side::popup(egui::Popup::from_response(&resp)), crate::ux_side::menu_anchor(ui.ctx(), rect))
            .kind(egui::PopupKind::Menu)
            .open_bool(&mut open)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
            .show(|ui| {
                picked = crate::ux_side::menu_body(ui, &p, id.with("menu"), &entries, 160.0, resp.id).map(|i| items[i].action);
            });
        match picked {
            Some(BadgeAction::Create) => actions.push(Action::OpenCreatePr(key.clone())),
            Some(BadgeAction::CopyLink) => {
                if let Some(pr) = &b.primary {
                    ui.ctx().copy_text(pr.url.clone());
                }
            }
            None => {}
        }
        if !open || picked.is_some() {
            app.ui.menu = None;
        }
    }
    // The others from this branch while the pointer is on the link or on their list.
    if !b.others.is_empty() {
        let slot = (key.clone(), salt.to_owned());
        let pointer = ui.ctx().pointer_hover_pos();
        let over_list = app.ui.pr_more.as_ref().is_some_and(|(s, r)| *s == slot && pointer.is_some_and(|pt| r.expand(4.0).contains(pt)));
        let forced = app.ui.pr_more_force.as_ref() == Some(key);
        if resp.hovered() || over_list || forced {
            let r = more_list(ui.ctx(), &p, &b.others, rect, &salt_id(key, salt), actions);
            app.ui.pr_more = Some((slot, r));
        } else if app.ui.pr_more.as_ref().is_some_and(|(s, _)| *s == slot) {
            app.ui.pr_more = None;
        }
    }
}

fn salt_id(key: &ThreadKey, salt: &str) -> String {
    format!("{salt}:{key}")
}

/// The `+N` list: one row per other pull request, `#n · state · checks — title`; clicking
/// opens it. Returns the list's rectangle.
fn more_list(ctx: &egui::Context, p: &Palette, others: &[yaac_protocol::PrSummary], link: Rect, id: &str, actions: &mut Vec<Action>) -> Rect {
    use crate::ux_side::{Entry, MenuRow};
    use yaac_core::design::{menu, row};
    // A flat menu 280 wide (the model picker's): each title cut with "…", whole in its tooltip.
    let mut entries = vec![Entry::Header("Also from this branch".into())];
    entries.extend(others.iter().map(|pr| {
        let text = format!("{} · {}", describe(pr), pr.title);
        Entry::Item(MenuRow { reason: Some(text.clone()), ..MenuRow::new(text).id(format!("pr.openOther.{}", pr.number)) })
    }));
    entries.push(Entry::Width(menu::WIDTH));
    entries.push(Entry::Scope("pr.others".into()));
    let size = egui::vec2(menu::WIDTH, menu::HEADER + row::ONE * others.len() as f32 + menu::PAD * 2.0);
    let at = crate::ux_side::place(ctx.content_rect(), link, size);
    let area = egui::Area::new(egui::Id::unique(("pr-more", id))).order(egui::Order::Foreground).fixed_pos(at).show(ctx, |ui| {
        if let Some(i) = crate::ux_side::menu_body(ui, p, egui::Id::unique(("pr-more-rows", id)), &entries, menu::WIDTH, egui::Id::unique(("pr-link-more", id))) {
            if let Some(pr) = others.get(i - 1) {
                actions.push(Action::OpenUrl(pr.url.clone()));
            }
        }
    });
    area.response.rect
}

// ── The Create PR modal (D120) ─────────────────────────────────────────────────────────

/// Target branch, title, description, Draft, "Ask the agent to write it", the push-first
/// notice, and Create / Cancel.
pub(crate) fn create_dialog(ctx: &egui::Context, app: &mut YaacApp, actions: &mut Vec<Action>) {
    let p = app.p;
    let Some(mut d) = app.client.state.create_pr.take() else { return };
    crate::dialogs::scrim(ctx, &p, "create-pr");
    let mut keep = true;
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) && !d.creating {
        keep = false;
    }
    let ask_blocked = d.ask_blocked(&app.client.state);
    let title_of = app.client.state.summary(&d.key).map(|s| s.title.clone()).unwrap_or_default();
    egui::Window::new("Create pull request")
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .frame(egui::Frame::popup(&ctx.global_style()).fill(p.raised).inner_margin(Margin::same(20)))
        .show(ctx, |ui| {
            ui.set_width(560.0);
            ui.label(RichText::new("Create pull request").font(theme::bold(size::SECTION + 1.5)));
            ui.add_space(2.0);
            let from = d.ready().and_then(|r| r.branch.clone()).unwrap_or_default();
            let repo = d.ready().and_then(|r| r.access.repo.as_ref()).map(|r| r.slug.clone()).unwrap_or_default();
            ui.label(widgets::secondary(if from.is_empty() { title_of.clone() } else { format!("{from} · {repo}") }, &p));
            ui.add_space(12.0);
            if let Prepare::Failed(e) = &d.prepare {
                ui.label(RichText::new(e).color(p.failed));
                ui.add_space(8.0);
            }
            // Target branch.
            ui.horizontal(|ui| {
                ui.label(RichText::new("Into").color(p.text2));
                ui.add_space(6.0);
                let label = if d.base.is_empty() { "Choose a branch".to_owned() } else { d.base.clone() };
                let r = widgets::selector(ui, &p, &label, d.ready().is_some() && !d.creating);
                if r.clicked() {
                    d.base_open = !d.base_open;
                }
                if d.base_open {
                    let mut open = true;
                    widgets::menu_popup(egui::Popup::from_response(&r), &p)
                        .kind(egui::PopupKind::Menu)
                        .align(egui::RectAlign::BOTTOM_START)
                        .open_bool(&mut open)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
                        .show(|ui| {
                            ui.set_min_width(240.0);
                            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                                let default = d.ready().and_then(|r| r.default_branch.clone());
                                for b in d.branches() {
                                    let (r, rect) = widgets::menu_row(ui, &p, b == d.base, true);
                                    let text = if Some(&b) == default.as_ref() { format!("{b}  (default)") } else { b.clone() };
                                    let g = widgets::elided(ui, &text, &theme::ui(size::UI), p.text, rect.width() - 16.0);
                                    ui.painter().galley(pos2(rect.left() + 8.0, rect.center().y - g.size().y / 2.0), g, p.text);
                                    if r.clicked() {
                                        actions.push(Action::PrBase(b));
                                    }
                                }
                            });
                        });
                    if !open {
                        d.base_open = false;
                    }
                }
            });
            ui.add_space(10.0);
            let writing = matches!(d.agent, Some(AgentDraft::Sending | AgentDraft::Writing(_)));
            ui.add_enabled_ui(!writing && !d.creating, |ui| {
                ui.label(RichText::new("Title").color(p.text2));
                let t = boxed(ui, &p, |ui| ui.add(egui::TextEdit::singleline(&mut d.title).frame(egui::Frame::NONE).desired_width(f32::INFINITY).hint_text("What this pull request does")));
                if t.changed() {
                    d.edited = true;
                }
                ui.add_space(8.0);
                ui.label(RichText::new("Description").color(p.text2));
                let b = boxed(ui, &p, |ui| ui.add(egui::TextEdit::multiline(&mut d.body).frame(egui::Frame::NONE).desired_width(f32::INFINITY).desired_rows(8).hint_text("Why, and what changed (markdown)")));
                if b.changed() {
                    d.edited = true;
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add_enabled_ui(!d.creating, |ui| ui.checkbox(&mut d.draft, "Draft"));
                ui.add_space(12.0);
                let ask = ui.add_enabled(ask_blocked.is_none(), egui::Button::new(RichText::new("Ask the agent to write it").color(p.primary)).frame(false));
                let ask = match &ask_blocked {
                    Some(why) => ask.on_disabled_hover_text(why),
                    None => ask.on_hover_text("Sends this thread's agent a message asking for a title and a description (it costs a turn); the reply fills them in."),
                };
                if ask.clicked() {
                    actions.push(Action::AskAgentPr);
                }
                match &d.agent {
                    Some(AgentDraft::Sending | AgentDraft::Writing(_)) => {
                        ui.add(egui::Spinner::new().size(12.0).color(p.text2));
                        ui.label(widgets::secondary("The agent is writing…", &p));
                    }
                    Some(AgentDraft::Failed(e)) => {
                        ui.label(RichText::new(e).color(p.failed).font(theme::ui(size::SMALL)));
                    }
                    None => {}
                }
            });
            ui.add_space(10.0);
            if let Some(n) = d.push_notice() {
                notice(ui, &p, &n, false);
            }
            if let Some(w) = d.uncommitted_warning() {
                notice(ui, &p, &w, true);
            }
            if let Some(e) = &d.error {
                ui.label(RichText::new(e).color(p.failed));
                ui.add_space(4.0);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let blocked = d.create_blocked();
                let create = ui.add_enabled_ui(blocked.is_none(), |ui| widgets::primary(ui, &p, if d.creating { "Creating…" } else { "Create" }, None)).inner;
                let create = match &blocked {
                    Some(why) if !d.creating => create.on_disabled_hover_text(why),
                    _ => create,
                };
                if create.clicked() {
                    actions.push(Action::CreatePr);
                }
                if widgets::plain(ui, &p, "Cancel", Some("Esc")).clicked() && !d.creating {
                    keep = false;
                }
            });
        });
    if keep {
        app.client.state.create_pr = Some(d);
    }
}

/// A text field on a faint fill (controls carry no outline, D58).
fn boxed(ui: &mut egui::Ui, p: &Palette, add: impl FnOnce(&mut egui::Ui) -> egui::Response) -> egui::Response {
    egui::Frame::new().fill(p.faint).corner_radius(5.0).inner_margin(Margin::symmetric(8, 6)).show(ui, add).inner
}

fn notice(ui: &mut egui::Ui, p: &Palette, text: &str, warn: bool) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
        if warn {
            icons::warning(ui.painter(), r.center(), 14.0, p.needs, p.raised);
        } else {
            icons::info(ui.painter(), r.center(), 14.0, p.text2);
        }
        ui.label(widgets::secondary(text, p));
    });
    ui.add_space(2.0);
}
