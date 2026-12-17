//! Settings → Tags for the native clients (Android): one row per tag with its fields (name,
//! colour, description), Save and Delete (which asks first), and a row that adds a tag. The
//! desktop draws the same page in egui (`crate::settings::tags`).

use serde_json::{Value, json};

use super::{action, args, field, section, submit, with};
use crate::app::HirdApp;

fn uses_line(used: usize) -> String {
    match used {
        0 => "On no thread".to_owned(),
        1 => "On 1 thread".to_owned(),
        n => format!("On {n} threads"),
    }
}

fn fields(name: &str, color: &str, description: &str) -> Vec<Value> {
    vec![
        with(field("name", "Name", name, "Bug, Review, Later…"), json!({ "required": true })),
        with(field("color", "Colour", color, "#rrggbb"), json!({ "required": true })),
        field("description", "Description", description, "What the tag is for (optional)"),
    ]
}

pub(super) fn view(app: &HirdApp) -> Value {
    let state = &app.client.state;
    let attached = state.hub.attached;
    let mut rows = vec![json!({ "id": "intro", "detail": crate::settings::tags::INTRO })];
    // A fuzzy filter over names and descriptions, best match first; it narrows on every edit.
    if !state.tags.is_empty() {
        let mut filter = with(field("filter", "Filter", &app.ui.tag_filter, "Find a tag"), json!({ "live": true, "action": "tags.filter" }));
        filter["value"] = json!(app.ui.tag_filter);
        rows.push(json!({ "id": "filter", "fields": [filter] }));
    }
    let shown = hird_core::tags::find(&state.tags, &app.ui.tag_filter);
    if !state.tags.is_empty() && shown.is_empty() {
        rows.push(json!({ "id": "none", "detail": format!("No tag matches “{}”.", app.ui.tag_filter.trim()) }));
    }
    for t in shown {
        let used = hird_core::tags::uses(state, &t.id);
        let mut delete = args(action("tags.delete", "Delete", attached), json!({ "tag": t.id }));
        delete["confirm"] = json!({
            "title": format!("Delete {}?", t.name),
            "text": match used {
                0 => "No thread wears it.".to_owned(),
                1 => "1 thread loses it.".to_owned(),
                n => format!("{n} threads lose it."),
            },
            "ok": "Delete",
        });
        rows.push(json!({
            "id": format!("tag-{}", t.id),
            "label": t.name,
            "detail": uses_line(used),
            "tag": { "color": t.color },
            "layout": "form",
            "fields": fields(&t.name, &t.color, &t.description),
            "actions": [
                with(submit(args(action("tags.save", "Save", attached), json!({ "tag": t.id })), false), json!({ "requireChange": true })),
                delete,
            ],
        }));
    }
    let new = hird_core::tags::TagDraft::new(&state.tags);
    rows.push(json!({
        "id": "add",
        "label": "New tag",
        "layout": "form",
        "fields": fields("", &new.color, ""),
        "actions": [submit(action("tags.add", "Add", attached), true)],
    }));
    json!({ "sections": [section("tags", "Tags", rows)] })
}

pub(super) fn command(app: &mut HirdApp, id: &str, values: &Value) -> Result<(), String> {
    let s = |k: &str| values.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    match id {
        "tags.add" | "tags.save" => {
            let tag = (id == "tags.save").then(|| s("tag"));
            if let Some(tag) = &tag && app.client.state.tag(tag).is_none() {
                return Err("That tag was deleted.".into());
            }
            if let Some(why) = hird_core::tags::problem(&app.client.state.tags, tag.as_deref(), &s("name"), &s("color"), &s("description")) {
                return Err(why);
            }
            app.client.put_tag(tag.as_deref(), &s("name"), &s("color"), &s("description"));
            Ok(())
        }
        "tags.filter" => {
            app.ui.tag_filter = s("filter");
            Ok(())
        }
        "tags.delete" => {
            let tag = s("tag");
            if app.client.state.tag(&tag).is_some() {
                app.client.delete_tag(&tag);
            }
            Ok(())
        }
        _ => Err(format!("Unknown tags action {id}.")),
    }
}
