//! Thread tags (docs/05-threads.md#tags): the user's own labels, each with a name, a colour and
//! a description. There is **one list** for the whole hub — never per target, machine or
//! project — kept in the hub's durable store (`hub/tags/*`). A thread names the tags it wears
//! in its view preferences ([`crate::state::ViewPref::tags`]), so tagging works the same for
//! every harness and every target, and survives a cleared cache.
//!
//! The sidebar can group by tag ([`crate::sidebar::Grouping::tag`]): one section per tag, in
//! the list's order, then "No tag". A thread with several tags is listed under each.

use serde::{Deserialize, Serialize};

/// One tag, as the hub keeps it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tag {
    /// Stable id (made up by the window that created the tag); renaming keeps it.
    pub id: String,
    /// The user's name for it; unique, ignoring case.
    pub name: String,
    /// `#rrggbb`.
    pub color: String,
    /// What the tag is for; may be empty.
    #[serde(default)]
    pub description: String,
}

impl Tag {
    /// The colour as red, green and blue; a grey when the stored text is not `#rrggbb`.
    pub fn rgb(&self) -> [u8; 3] {
        parse_color(&self.color).unwrap_or([0x8a, 0x8a, 0x8a])
    }
}

/// The longest name, in characters (the hub refuses longer ones too).
pub const NAME_MAX: usize = 40;
/// The longest description, in characters.
pub const DESCRIPTION_MAX: usize = 500;

/// The colours the tag editor offers first, in order. Any `#rrggbb` may be typed instead.
pub const SWATCHES: [&str; 12] = [
    "#e5484d", "#f76b15", "#ffc53d", "#46a758", "#12a594", "#00a2c7",
    "#3e63dd", "#6e56cf", "#ab4aba", "#d6409f", "#8d8d8d", "#a18072",
];

/// `#rrggbb` (or `rrggbb`) as red, green and blue.
pub fn parse_color(text: &str) -> Option<[u8; 3]> {
    let hex = text.trim();
    let hex = hex.strip_prefix('#').unwrap_or(hex);
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

/// `#rrggbb` for a colour.
pub fn format_color([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// A fresh tag id from something unique to this window and moment (an operation id): only
/// letters, digits, `-` and `_` are kept, as the hub requires.
pub fn new_id(unique: &str) -> String {
    let clean: String = unique.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(56).collect();
    format!("tag-{clean}")
}

/// The swatch for a new tag: the first one no tag uses yet, else the next in turn.
pub fn next_color(tags: &[Tag]) -> &'static str {
    SWATCHES
        .iter()
        .find(|c| !tags.iter().any(|t| t.color.eq_ignore_ascii_case(c)))
        .copied()
        .unwrap_or(SWATCHES[tags.len() % SWATCHES.len()])
}

/// Why a tag the user is editing cannot be saved yet, if it cannot: the same rules the hub
/// applies, checked before sending so the editor can say so at once.
pub fn problem(tags: &[Tag], id: Option<&str>, name: &str, color: &str, description: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return Some("A tag needs a name.".into());
    }
    if name.chars().count() > NAME_MAX {
        return Some(format!("A tag name has at most {NAME_MAX} characters."));
    }
    if description.trim().chars().count() > DESCRIPTION_MAX {
        return Some(format!("A tag description has at most {DESCRIPTION_MAX} characters."));
    }
    if parse_color(color).is_none() {
        return Some("A tag colour is written #rrggbb.".into());
    }
    let lower = name.to_lowercase();
    if tags.iter().any(|t| Some(t.id.as_str()) != id && t.name.to_lowercase() == lower) {
        return Some(format!("There is already a tag named {name}."));
    }
    None
}

/// Merge `hub/tags/get`'s result or a `hub/tags/changed` notification (`{ tags: [...] }`).
pub fn parse_list(v: &serde_json::Value) -> Option<Vec<Tag>> {
    serde_json::from_value(v.get("tags")?.clone()).ok()
}

/// Settings → Tags while the user writes a tag: a new one (`id: None`) or a change to one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagDraft {
    /// The tag being changed; `None` for a new one.
    pub id: Option<String>,
    pub name: String,
    pub color: String,
    pub description: String,
}

impl TagDraft {
    /// A new tag, with the next unused swatch.
    pub fn new(tags: &[Tag]) -> Self {
        Self { id: None, name: String::new(), color: next_color(tags).to_owned(), description: String::new() }
    }

    /// A change to `tag`.
    pub fn edit(tag: &Tag) -> Self {
        Self { id: Some(tag.id.clone()), name: tag.name.clone(), color: tag.color.clone(), description: tag.description.clone() }
    }

    /// Why it cannot be saved yet, if it cannot.
    pub fn problem(&self, tags: &[Tag]) -> Option<String> {
        problem(tags, self.id.as_deref(), &self.name, &self.color, &self.description)
    }
}

/// The tags that match `query` by the Commander's fuzzy match ([`crate::commands::fuzzy_score`]),
/// best first: a match in the name counts double one in the description; ties keep the list's
/// order. An empty query is the whole list, in its order.
pub fn find<'a>(tags: &'a [Tag], query: &str) -> Vec<&'a Tag> {
    let query = query.trim();
    if query.is_empty() {
        return tags.iter().collect();
    }
    let mut scored: Vec<(u32, usize, &Tag)> = tags.iter().enumerate()
        .filter_map(|(i, t)| {
            let score = (crate::commands::fuzzy_score(query, &t.name) * 2).max(crate::commands::fuzzy_score(query, &t.description));
            (score > 0).then_some((score, i, t))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, t)| t).collect()
}

/// The Tags dialog's filter field.
pub const FILTER: &str = "filter";
/// The Tags dialog's checklist.
pub const LIST: &str = "tags";
/// How the Tags dialog is driven from the keyboard, under its filter.
pub const KEYS_CAPTION: &str = "↑ ↓ move · Space ticks · Enter saves";

/// How many threads wear a tag (Settings → Tags says so before deleting it).
pub fn uses(state: &crate::state::AppState, id: &str) -> usize {
    state.view.values().filter(|v| v.tags.iter().any(|t| t == id)).count()
}

/// The Tags dialog of one or more threads (the thread menu's **Tags…**, the selection's
/// **Tag…**): a checkbox per tag of the one list, **Save**, **Manage tags…** (Settings → Tags)
/// and Cancel. For several threads a box starts ticked when every one of them has the tag;
/// saving puts each ticked tag on all of them and takes each unticked one off all of them —
/// a tag the user did not touch is left as it was on each thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagsDialog {
    /// The threads.
    pub keys: Vec<crate::key::ThreadKey>,
    /// "Tags for “title”" or "Tags for 3 threads".
    pub title: String,
    /// The boxes ticked now (tag ids).
    pub chosen: std::collections::BTreeSet<String>,
    /// The boxes the user changed (tag ids): only these are applied.
    pub touched: std::collections::BTreeSet<String>,
    /// The filter: fuzzy, over names and descriptions ([`find`]).
    pub query: String,
}

/// The Tags dialog's id (`dialog.tags…` anchors).
pub const DIALOG_ID: &str = "tags";
/// Its action that opens Settings → Tags.
pub const MANAGE_ACTION: &str = "manage";

impl TagsDialog {
    /// The dialog for these threads, or `None` when none of them is known.
    pub fn new(state: &crate::state::AppState, keys: &[crate::key::ThreadKey]) -> Option<Self> {
        let keys: Vec<_> = keys.iter().filter(|k| state.summary(k).is_some()).cloned().collect();
        let first = keys.first()?;
        let title = match keys.len() {
            1 => format!("Tags for {}", crate::dialog_view::quoted(&state.summary(first)?.title)),
            n => format!("Tags for {n} threads"),
        };
        let chosen = state.tags.iter()
            .filter(|t| keys.iter().all(|k| state.has_tag(k, &t.id)))
            .map(|t| t.id.clone())
            .collect();
        Some(Self { keys, title, chosen, touched: Default::default(), query: String::new() })
    }

    /// Tick or untick a tag's box.
    pub fn set(&mut self, id: &str, on: bool) {
        if on {
            self.chosen.insert(id.to_owned());
        } else {
            self.chosen.remove(id);
        }
        self.touched.insert(id.to_owned());
    }

    /// Flip a tag's box.
    pub fn toggle(&mut self, id: &str) {
        let on = !self.chosen.contains(id);
        self.set(id, on);
    }

    /// The tags the filter shows, best first ([`find`]).
    pub fn shown<'a>(&self, state: &'a crate::state::AppState) -> Vec<&'a Tag> {
        find(&state.tags, &self.query)
    }

    /// The dialog, opened on its filter: **Filter** (fuzzy, over names and descriptions; how
    /// the keys work under it), then the tags it shows as a checklist with their colours —
    /// ↑ ↓ move the cursor from the filter, Space ticks the row under it, Enter saves — or a
    /// line saying none matches; Save, Manage tags… and Cancel. With no tags at all, a line
    /// sending the user to Settings → Tags.
    pub fn view(&self, state: &crate::state::AppState) -> crate::dialog_view::DialogView {
        use crate::dialog_view::{Action, Block, Control, DialogView, DialogWidth, ListView, Value};
        let mut v = DialogView::new(DIALOG_ID, self.title.clone(), DialogWidth::Confirm);
        if state.tags.is_empty() {
            v.body.push(Block::prose("There are no tags yet. Make them in Settings → Tags: each has a name, a colour and a description, and every thread can wear any of them."));
            v.actions = vec![Action::primary(MANAGE_ACTION, "Manage tags…"), Action::cancel()];
            return v;
        }
        v.body.push(Block::Group {
            label: "Filter".into(),
            value: Value::Controls {
                controls: vec![Control::Field { name: FILTER.into(), value: self.query.clone(), placeholder: "Find a tag".into(), lines: 1, width: None, error: None }],
            },
            caption: Some(KEYS_CAPTION.into()),
        });
        let shown = self.shown(state);
        let ticked = state.tags.iter().filter(|t| self.chosen.contains(&t.id)).count();
        v.body.push(Block::List(ListView {
            name: LIST.into(),
            header: format!("{ticked} of {} ticked", state.tags.len()),
            action: None,
            items: shown.iter().map(|t| (t.id.clone(), t.name.clone())).collect(),
            note: shown.is_empty().then(|| format!("No tag matches {}.", crate::dialog_view::quoted(self.query.trim()))),
            query: Some(FILTER.into()),
            checks: Some(shown.iter().map(|t| self.chosen.contains(&t.id)).collect()),
            dots: shown.iter().map(|t| t.color.clone()).collect(),
        }));
        v.focus = Some(FILTER.into());
        v.actions = vec![Action::primary("save", "Save"), Action::quiet(MANAGE_ACTION, "Manage tags…"), Action::cancel()];
        v
    }

    /// What saving changes: each thread whose tags change, with all its tags after. A thread
    /// keeps the order its tags were put on in; new ones go last.
    pub fn changes(&self, state: &crate::state::AppState) -> Vec<(crate::key::ThreadKey, Vec<String>)> {
        self.keys.iter().filter_map(|k| {
            let before: Vec<String> = state.view.get(k).map(|v| v.tags.clone()).unwrap_or_default();
            let mut after: Vec<String> = before.iter()
                .filter(|id| !self.touched.contains(*id) || self.chosen.contains(*id))
                .cloned()
                .collect();
            for t in &state.tags {
                if self.touched.contains(&t.id) && self.chosen.contains(&t.id) && !after.contains(&t.id) {
                    after.push(t.id.clone());
                }
            }
            (after != before).then(|| (k.clone(), after))
        }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(id: &str, name: &str, color: &str) -> Tag {
        Tag { id: id.into(), name: name.into(), color: color.into(), description: String::new() }
    }

    #[test]
    fn colours_parse_with_or_without_the_hash_and_round_trip() {
        assert_eq!(parse_color("#e5484d"), Some([0xe5, 0x48, 0x4d]));
        assert_eq!(parse_color("E5484D"), Some([0xe5, 0x48, 0x4d]));
        assert_eq!(parse_color("#e548"), None);
        assert_eq!(parse_color("#gg0000"), None);
        assert_eq!(format_color([0xe5, 0x48, 0x4d]), "#e5484d");
        assert_eq!(tag("a", "A", "nonsense").rgb(), [0x8a, 0x8a, 0x8a]);
    }

    #[test]
    fn a_new_id_keeps_only_what_the_hub_accepts() {
        assert_eq!(new_id("op-ab:c/1-2"), "tag-op-abc1-2");
    }

    #[test]
    fn a_new_tag_takes_the_first_unused_swatch() {
        assert_eq!(next_color(&[]), SWATCHES[0]);
        assert_eq!(next_color(&[tag("a", "A", SWATCHES[0])]), SWATCHES[1]);
    }

    #[test]
    fn names_are_unique_ignoring_case_but_a_tag_may_keep_its_own() {
        let tags = [tag("a", "Review", "#e5484d")];
        assert!(problem(&tags, None, "review", "#000000", "").is_some());
        assert!(problem(&tags, Some("a"), "REVIEW", "#000000", "").is_none());
        assert!(problem(&tags, None, "  ", "#000000", "").is_some());
        assert!(problem(&tags, None, "Bug", "red", "").is_some());
        assert!(problem(&tags, None, "Bug", "#ff0000", "").is_none());
    }

    fn state_with(tags: &[Tag], threads: &[(&str, &[&str])]) -> crate::state::AppState {
        let mut s = crate::state::AppState::new();
        s.tags = tags.to_vec();
        for (id, on) in threads {
            let key = crate::key::ThreadKey::new("lab", *id);
            let summary: hird_protocol::ThreadSummary = serde_json::from_value(serde_json::json!({
                "id": id, "title": id, "instance": "fake", "cwd": "/home/user/project", "state": "done", "preview": "",
                "model": "opus", "control": "free", "originKind": "hird", "createdAt": "2026-11-27T00:00:00Z", "updatedAt": "2026-11-27T00:00:00Z"
            })).unwrap();
            s.upsert_summary(&key.target, summary);
            s.view.entry(key).or_default().tags = on.iter().map(|t| (*t).to_owned()).collect();
        }
        s
    }

    #[test]
    fn the_dialog_ticks_what_every_thread_has_and_changes_only_what_the_user_touched() {
        let tags = [tag("a", "Bug", "#ff0000"), tag("b", "Review", "#00ff00"), tag("c", "Later", "#0000ff")];
        let s = state_with(&tags, &[("one", &["b", "a"]), ("two", &["a"])]);
        let keys = [crate::key::ThreadKey::new("lab", "one"), crate::key::ThreadKey::new("lab", "two")];
        let mut d = TagsDialog::new(&s, &keys).unwrap();
        assert_eq!(d.title, "Tags for 2 threads");
        assert_eq!(d.chosen.iter().map(String::as_str).collect::<Vec<_>>(), ["a"]);
        assert!(d.changes(&s).is_empty());
        d.toggle("c");
        d.toggle("a");
        // "b" was not touched: "one" keeps it, "two" does not get it.
        assert_eq!(d.changes(&s), vec![
            (keys[0].clone(), vec!["b".to_owned(), "c".to_owned()]),
            (keys[1].clone(), vec!["c".to_owned()]),
        ]);
        let view = d.view(&s);
        assert_eq!(view.id, DIALOG_ID);
        assert!(view.actions.iter().any(|a| a.name == MANAGE_ACTION));
    }

    #[test]
    fn the_filter_is_fuzzy_over_names_then_descriptions_best_first() {
        let mut tags = vec![tag("a", "Blocked", "#ff0000"), tag("b", "Backlog", "#00ff00"), tag("c", "Review", "#0000ff")];
        tags[2].description = "Ready to read the diff".into();
        let names = |q: &str| find(&tags, q).iter().map(|t| t.name.as_str()).collect::<Vec<_>>();
        assert_eq!(names(""), ["Blocked", "Backlog", "Review"]);
        assert_eq!(names("bl"), ["Blocked", "Backlog"], "a run in Blocked first, letters in order in Backlog");
        assert_eq!(names("diff"), ["Review"], "the description matches too");
        assert!(names("zzz").is_empty());
    }

    #[test]
    fn the_dialog_lists_what_the_filter_shows_as_a_checklist_opened_on_the_filter() {
        use crate::dialog_view::Block;
        let tags = [tag("a", "Bug", "#ff0000"), tag("b", "Review", "#00ff00")];
        let s = state_with(&tags, &[("one", &["b"])]);
        let mut d = TagsDialog::new(&s, &[crate::key::ThreadKey::new("lab", "one")]).unwrap();
        d.query = "rev".into();
        let view = d.view(&s);
        assert_eq!(view.focus.as_deref(), Some(FILTER));
        let list = view.body.iter().find_map(|b| if let Block::List(l) = b { Some(l) } else { None }).unwrap();
        assert_eq!(list.items, [("b".to_owned(), "Review".to_owned())]);
        assert_eq!(list.checks.as_deref(), Some(&[true][..]));
        assert_eq!(list.dots, ["#00ff00"]);
        assert_eq!(list.query.as_deref(), Some(FILTER));
        d.query = "nothing".into();
        let view = d.view(&s);
        let list = view.body.iter().find_map(|b| if let Block::List(l) = b { Some(l) } else { None }).unwrap();
        assert!(list.items.is_empty() && list.note.is_some());
    }

    #[test]
    fn with_no_tags_the_dialog_sends_the_user_to_make_some() {
        let s = state_with(&[], &[("one", &[])]);
        let d = TagsDialog::new(&s, &[crate::key::ThreadKey::new("lab", "one")]).unwrap();
        let view = d.view(&s);
        assert_eq!(view.actions.first().map(|a| a.name.as_str()), Some(MANAGE_ACTION));
    }

    #[test]
    fn the_list_reads_from_the_hubs_answer() {
        let v = serde_json::json!({ "tags": [{ "id": "a", "name": "Bug", "color": "#ff0000" }] });
        let list = parse_list(&v).unwrap();
        assert_eq!(list, vec![tag("a", "Bug", "#ff0000")]);
    }
}
