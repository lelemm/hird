//! Settings → Tags: the user's thread tags, one list for the whole hub — never per target,
//! machine or project (docs/05-threads.md#tags). Each tag has a name, a colour and a
//! description; New tag…, Edit and Delete (which asks a second time, saying how many threads
//! wear it). Tags are put on threads from the thread menu's **Tags…**.

use egui::{Color32, RichText, Sense, Ui, vec2};
use hird_core::design::{space, text};
use hird_core::tags::{self, Tag, TagDraft};

use crate::app::HirdApp;
use crate::settings::{heading, paragraph};

pub(crate) const INTRO: &str = "Tags are your own labels for threads: a name, a colour and what the tag is for. \
There is one list for every machine and project. Put tags on a thread from its menu (Tags…), and group the sidebar by tag from its Group menu.";

fn colour(t: &Tag) -> Color32 {
    let [r, g, b] = t.rgb();
    Color32::from_rgb(r, g, b)
}

fn dot(ui: &mut Ui, c: Color32, size: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    ui.painter().circle_filled(rect.center(), size / 2.0 - 1.0, c);
    resp
}

pub(crate) fn show(ui: &mut Ui, app: &mut HirdApp) {
    let p = app.p;
    heading(ui, &p, "Tags", text::TITLE, "settings.title");
    ui.add_space(space::XL);
    paragraph(ui, &p, INTRO, text::CAPTION);
    ui.add_space(space::L);
    let attached = app.client.state.hub.attached;
    if app.ui.tag_draft.is_none() && ui.add_enabled(attached, egui::Button::new("New tag…")).clicked() {
        app.ui.tag_draft = Some(TagDraft::new(&app.client.state.tags));
        app.ui.tag_delete = None;
    }
    if app.ui.tag_draft.as_ref().is_some_and(|d| d.id.is_none()) {
        ui.add_space(space::M);
        editor(ui, app);
    }
    ui.add_space(space::L);
    // A fuzzy filter over names and descriptions, best match first (the Tags dialog's).
    if !app.client.state.tags.is_empty() {
        ui.add(egui::TextEdit::singleline(&mut app.ui.tag_filter).hint_text("Find a tag").desired_width(280.0));
    }
    let list: Vec<Tag> = tags::find(&app.client.state.tags, &app.ui.tag_filter).into_iter().cloned().collect();
    if app.client.state.tags.is_empty() {
        ui.label(RichText::new("There are no tags yet.").color(p.text2));
    } else if list.is_empty() {
        ui.add_space(space::S);
        ui.label(RichText::new(format!("No tag matches “{}”.", app.ui.tag_filter.trim())).color(p.text2));
    }
    for t in &list {
        ui.add_space(space::S);
        if app.ui.tag_draft.as_ref().is_some_and(|d| d.id.as_deref() == Some(t.id.as_str())) {
            editor(ui, app);
            continue;
        }
        ui.horizontal(|ui| {
            dot(ui, colour(t), 14.0);
            ui.label(RichText::new(&t.name).strong().color(p.text));
            let used = tags::uses(&app.client.state, &t.id);
            ui.label(RichText::new(match used {
                0 => "on no thread".to_owned(),
                1 => "on 1 thread".to_owned(),
                n => format!("on {n} threads"),
            }).color(p.text2));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if app.ui.tag_delete.as_deref() == Some(t.id.as_str()) {
                    if ui.button("Cancel").clicked() {
                        app.ui.tag_delete = None;
                    }
                    if ui.button(RichText::new("Delete").color(p.failed)).clicked() {
                        app.client.delete_tag(&t.id);
                        app.ui.tag_delete = None;
                    }
                } else {
                    if ui.add_enabled(attached, egui::Button::new("Delete")).clicked() {
                        app.ui.tag_delete = Some(t.id.clone());
                    }
                    if ui.add_enabled(attached, egui::Button::new("Edit")).clicked() {
                        app.ui.tag_draft = Some(TagDraft::edit(t));
                        app.ui.tag_delete = None;
                    }
                }
            });
        });
        if app.ui.tag_delete.as_deref() == Some(t.id.as_str()) {
            let used = tags::uses(&app.client.state, &t.id);
            let what = match used {
                0 => "No thread wears it.".to_owned(),
                1 => "1 thread loses it.".to_owned(),
                n => format!("{n} threads lose it."),
            };
            ui.label(RichText::new(format!("Delete {}? {what}", t.name)).color(p.failed));
        }
        if !t.description.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(22.0);
                ui.label(RichText::new(&t.description).color(p.text2));
            });
        }
    }
}

/// The form of the tag being written: name, description, colour (a swatch or `#rrggbb`), Save
/// and Cancel; why it cannot be saved yet, under it.
fn editor(ui: &mut Ui, app: &mut HirdApp) {
    let p = app.p;
    let Some(mut d) = app.ui.tag_draft.take() else { return };
    let mut keep = true;
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.label(RichText::new(if d.id.is_some() { "Edit tag" } else { "New tag" }).strong().color(p.text));
        ui.add_space(space::S);
        ui.label(RichText::new("Name").color(p.text2));
        ui.add(egui::TextEdit::singleline(&mut d.name).char_limit(tags::NAME_MAX).desired_width(f32::INFINITY));
        ui.add_space(space::S);
        ui.label(RichText::new("Description").color(p.text2));
        ui.add(egui::TextEdit::multiline(&mut d.description).char_limit(tags::DESCRIPTION_MAX)
            .desired_rows(2).desired_width(f32::INFINITY).hint_text("What the tag is for (optional)"));
        ui.add_space(space::S);
        ui.label(RichText::new("Colour").color(p.text2));
        ui.horizontal_wrapped(|ui| {
            for s in tags::SWATCHES {
                let Some([r, g, b]) = tags::parse_color(s) else { continue };
                let chosen = d.color.eq_ignore_ascii_case(s);
                let resp = dot(ui, Color32::from_rgb(r, g, b), if chosen { 22.0 } else { 18.0 }).on_hover_text(s);
                if chosen {
                    ui.painter().circle_stroke(resp.rect.center(), resp.rect.width() / 2.0, egui::Stroke::new(2.0, p.text));
                }
                if resp.clicked() {
                    d.color = s.to_owned();
                }
            }
            ui.add(egui::TextEdit::singleline(&mut d.color).desired_width(80.0).hint_text("#rrggbb"));
        });
        ui.add_space(space::M);
        let problem = d.problem(&app.client.state.tags);
        ui.horizontal(|ui| {
            let save = ui.add_enabled(problem.is_none() && app.client.state.hub.attached, egui::Button::new("Save"));
            if save.clicked() {
                app.client.put_tag(d.id.as_deref(), &d.name, &d.color, &d.description);
                keep = false;
            }
            if ui.button("Cancel").clicked() {
                keep = false;
            }
        });
        // An empty name is the form's start, not a mistake to point at.
        if let Some(why) = problem.filter(|_| !d.name.trim().is_empty()) {
            ui.label(RichText::new(why).color(p.failed));
        }
    });
    if keep {
        app.ui.tag_draft = Some(d);
    }
}
