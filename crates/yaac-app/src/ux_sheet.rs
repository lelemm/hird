//! The state sheets as screenshot scenes (`ux-states-<page>`): the fixture of
//! [`yaac_core::design::sheet`] drawn cell by cell through the [`crate::ux`] painters the
//! production screens call, with each cell's state forced. Screenshot mode only: no production
//! entry point leads here.

use egui::{Pos2, Rect, Ui, pos2, vec2};
use yaac_core::design::sheet::{self, Cell, Component, SurfaceRole};
use yaac_core::design::{Interaction, row, text};

use crate::anchors;
use crate::theme::Palette;
use crate::ux::{self, Lead, LineRow, MetaLine, Painted};

fn rect(origin: Pos2, r: sheet::Rect) -> Rect {
    Rect::from_min_size(origin + vec2(r[0], r[1]), vec2(r[2], r[3]))
}

fn meta(m: &sheet::Meta) -> MetaLine<'_> {
    MetaLine { provider: &m.provider, branch: &m.branch, git: m.git, workers: m.workers }
}

/// Draws `page` with its top-left corner at `origin`, recording every cell's anchors.
pub(crate) fn show(ui: &mut Ui, p: &Palette, origin: Pos2, page: &sheet::Page) {
    let painter = ui.painter().clone();
    painter.rect_filled(Rect::from_min_size(origin, vec2(page.size[0], page.size[1])), 0.0, p.bg);
    for s in &page.surfaces {
        let fill = match s.role {
            SurfaceRole::Panel => p.panel,
            SurfaceRole::Popup => p.raised,
        };
        painter.rect_filled(rect(origin, s.rect), 0.0, fill);
    }
    for c in &page.cells {
        if let (Some(caption), Some(cr)) = (&c.caption, c.caption_rect) {
            let cr = rect(origin, cr);
            let g = ui.fonts_mut(|f| f.layout_no_wrap(caption.clone(), ux::font(text::CAPTION), p.text2));
            painter.galley(pos2(cr.left(), cr.top() + (cr.height() - g.size().y) / 2.0), g, p.text2);
        }
        let parts = cell(ui, p, origin, &page.id, c);
        let base = format!("sheet.{}.{}", page.id, c.id);
        for (part, painted) in parts {
            let id = if part.is_empty() { base.clone() } else { format!("{base}.{part}") };
            anchors::record(ui.ctx(), id, painted);
        }
    }
}

/// One cell; returns its anchors: the cell's own (part "") and its parts'.
fn cell(ui: &mut Ui, p: &Palette, origin: Pos2, page: &str, c: &Cell) -> Vec<(String, Painted)> {
    let r = rect(origin, c.rect);
    let st = c.state;
    let one = |painted: Painted| vec![(String::new(), painted)];
    match &c.component {
        Component::SidebarRow(s) => one(ux::sidebar_row(
            ui,
            p,
            r,
            st,
            &ux::ThreadRow { lead: Lead::Mark(ux::mark_of(s.mark)), title: &s.title, age: &s.age, meta: meta(&s.meta), action: s.action, unread: s.unread_style },
        )),
        Component::DockRow(d) => one(ux::dock_row(
            ui,
            p,
            r,
            st,
            &ux::DockRow {
                lead: Lead::Mark(ux::mark_of(d.mark)),
                title: &d.title,
                status: &d.status,
                age: &d.age,
                doing: &d.doing,
                meta: meta(&d.meta),
                pr: &d.pr,
                model: &d.model,
                target: &d.target,
            },
        )),
        Component::MenuItem(m) => one(ux::menu_item(ui, p, r, st, m)),
        Component::TreeRow(t) => {
            let trailing = t.git.as_deref().map(|g| (g, Some(ux::git_letter_color(p, g))));
            one(ux::line_row(ui, p, r, st, &LineRow { lead: Lead::Node(t.node), label: &t.name, trailing, depth: t.depth }))
        }
        Component::NavRow(n) => one(ux::line_row(ui, p, r, st, &LineRow { lead: Lead::None, label: &n.label, trailing: None, depth: 0 })),
        Component::Button(b) => {
            let bt = ux::ButtonText { variant: b.variant, label: &b.label, hint: b.hint.as_deref() };
            let size = ux::button_size(ui, &bt);
            let br = Rect::from_min_size(pos2(r.left(), r.center().y - size.y / 2.0), size);
            one(ux::paint_button(ui, p, br, st, &bt))
        }
        Component::Input(i) => one(ux::paint_field(
            ui,
            p,
            r,
            st,
            &ux::FieldText { label: &i.label, value: &i.value, placeholder: &i.placeholder, message: i.message.as_deref() },
        )),
        Component::Tab(t) => {
            let size = ux::tab_size(ui, &t.title, t.closable);
            let tr = Rect::from_min_size(pos2(r.left(), r.center().y - size.y / 2.0), size);
            one(ux::paint_tab(ui, p, tr, st, &t.title, t.closable))
        }
        Component::Toggle(t) => one(ux::paint_toggle(ui.painter(), p, ux::toggle_hit(r.left(), r.center().y), st, t.on)),
        Component::Checkbox(cb) => one(ux::paint_checkbox(ui, p, ux::checkbox_hit(ui, r.left(), r.center().y, &cb.label), st, cb.checked, &cb.label)),
        Component::Scroll(s) => scroll(ui, p, r, st, s),
        Component::SidebarTop(t) => {
            let mut parts = ux::sidebar_top(ui, p, r, t);
            parts.insert(0, (String::new(), Painted { visual: r, hit: r, text: None }));
            parts
        }
        Component::GroupHeader(h) => {
            let hp = ux::group_header(
                ui,
                p,
                r,
                st,
                &ux::Header {
                    style: h.style,
                    name: &h.name,
                    count: h.count,
                    target: &h.target,
                    connection: h.connection.as_deref(),
                    retry: h.retry.as_deref(),
                },
            );
            let mut out = vec![(String::new(), hp.whole)];
            if let Some(b) = hp.count {
                out.push(("count".to_owned(), Painted { visual: b, hit: b, text: None }));
            }
            if let Some(b) = hp.retry {
                out.push(("retry".to_owned(), Painted { visual: b, hit: b, text: Some(b) }));
            }
            out
        }
        Component::WorkedLine(w) => one(ux::worked_line(ui, p, r, st, &format!("{} · {}", w.text, w.steps))),
        Component::ActivityLeaf(l) => one(ux::activity_step(
            ui,
            p,
            r,
            st,
            &ux::Step { mark: l.mark, text: &l.text, holds: &l.holds, hide: &l.hide, body: &l.body, mono: l.mono },
        )),
        Component::ControlRow(cr) => {
            let mut parts = ux::control_row(ui, p, r, cr);
            let whole = parts.iter().map(|(_, q)| q.visual).reduce(Rect::union).unwrap_or(r);
            parts.insert(0, (String::new(), Painted { visual: whole, hit: whole, text: None }));
            parts
        }
        Component::Menu(m) => {
            // Opening a menu puts the keyboard cursor on the checked item.
            let checked: Vec<bool> = m.groups.iter().flat_map(|g| g.items.iter().map(|i| i.checked)).collect();
            let items = ux::paint_menu(ui, p, r, m, |i| yaac_core::design::Interaction { hovered: checked.get(i).copied().unwrap_or(false), ..Default::default() });
            let mut out = vec![(String::new(), Painted { visual: r, hit: r, text: None })];
            out.extend(items.into_iter().enumerate().map(|(i, q)| (format!("item-{}", i + 1), q)));
            out
        }
        Component::Icon(ic) => {
            let painter = ui.painter();
            let code = char::from_u32(ic.code).unwrap_or('?');
            let big = Rect::from_min_size(pos2(r.left() + row::PAD_X, r.center().y - row::SLOT / 2.0), egui::Vec2::splat(row::SLOT));
            let ink = ux::glyph(painter, big.center(), row::ICON, code, p.text);
            let small = Rect::from_min_size(pos2(big.right() + row::GAP, r.center().y - row::SLOT / 2.0), egui::Vec2::splat(row::SLOT));
            ux::glyph(painter, small.center(), text::CAPTION.size, code, p.text);
            let label = format!("{}  {:04X}", ic.name, ic.code);
            let g = ui.fonts_mut(|f| f.layout_no_wrap(label, ux::font(text::CAPTION), p.text2));
            let tr = Rect::from_min_size(pos2(small.right() + row::GAP, r.center().y - g.size().y / 2.0), g.size());
            painter.galley(tr.min, g, p.text2);
            vec![(String::new(), Painted { visual: ink, hit: r, text: Some(tr) })]
        }
        Component::Dialog(d) => {
            // The card from the cell's top-left, never taller than the cell; its parts anchor
            // themselves (`sheet.<page>.<cell>.title`, `.field.<name>`, `.action.<name>`).
            let sz = crate::ux_dialog::size(ui, &d.view, r.height() + yaac_core::design::depth::DIALOG_MARGIN * 2.0);
            let card = Rect::from_min_size(r.min, sz.card);
            let forced: Vec<(String, Interaction)> = d.parts.iter().map(|ps| (ps.part.clone(), ps.state)).collect();
            let prefix = format!("sheet.{page}.{}", c.id);
            crate::ux_dialog::card(ui, p, card, &d.view, &sz, egui::Id::unique(("sheet-dialog", prefix.as_str())), &prefix, &forced, None);
            Vec::new()
        }
        Component::ShowMore(v) | Component::SectionToggle(v) => one(ux::disclosure_line(ui, p, r, st, if st.open { &v.open } else { &v.closed })),
    }
}

/// A scroll cell: the lines, clipped to the area less its gutter, at the fixture's offset, and
/// the scrollbar.
fn scroll(ui: &Ui, p: &Palette, r: Rect, st: yaac_core::design::Interaction, s: &sheet::Scroll) -> Vec<(String, Painted)> {
    let font = if s.mono { ux::mono() } else { ux::font(text::UI) };
    let gutter = ux::gutter(r, s.axis);
    let view = match s.axis {
        ux::Axis::Vertical => Rect::from_min_max(r.min, pos2(gutter.left(), r.bottom())),
        ux::Axis::Horizontal => Rect::from_min_max(r.min, pos2(r.right(), gutter.top())),
    };
    // Lines start at the area's edge; scrolling only down, a line too long is cut with "…".
    let galleys: Vec<_> = s
        .lines
        .iter()
        .map(|l| match s.axis {
            ux::Axis::Vertical => crate::widgets::elided(ui, l, &font, p.text, view.width()),
            ux::Axis::Horizontal => ui.fonts_mut(|f| f.layout_no_wrap(l.clone(), font.clone(), p.text)),
        })
        .collect();
    let pad = 0.0;
    let content_w = galleys.iter().map(|g| g.size().x).fold(0.0_f32, f32::max) + pad * 2.0;
    let content_h = text::UI.line * galleys.len() as f32;
    let (view_len, content_len) = match s.axis {
        ux::Axis::Vertical => (view.height(), content_h),
        ux::Axis::Horizontal => (view.width(), content_w),
    };
    let shift = (content_len - view_len).max(0.0) * s.offset;
    let painter = ui.painter().with_clip_rect(view);
    for (i, g) in galleys.into_iter().enumerate() {
        let (dx, dy) = match s.axis {
            ux::Axis::Vertical => (0.0, shift),
            ux::Axis::Horizontal => (shift, 0.0),
        };
        let top = view.top() + text::UI.line * i as f32 - dy;
        let y = top + (text::UI.line - g.size().y) / 2.0;
        painter.galley(pos2(view.left() + pad - dx, y), g, p.text);
    }
    let bar = ux::paint_scrollbar(ui.painter(), p, r, s.axis, view_len, content_len, s.offset, st);
    vec![(String::new(), Painted { visual: r, hit: r, text: None }), ("thumb".to_owned(), bar)]
}
