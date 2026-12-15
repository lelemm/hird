//! The same rows feed desktop painting and the Android sidebar frame. Only Rust
//! sees the wire's UTF-8 offsets. Neither renderer has to guess a string index.
use super::{HirdApp, ThreadKey, hub_find};
use hird_core::time;
use hird_protocol::TextRange;
use serde::Serialize;

#[derive(Serialize)]
pub(crate) struct Section {
    pub heading: &'static str,
    pub rows: Vec<Row>,
    pub notes: Vec<String>,
    pub more: Option<&'static str>,
}

#[derive(Serialize)]
pub(crate) struct Row {
    #[serde(skip)]
    pub key: ThreadKey,
    pub id: String,
    pub title: String,
    pub machine: String,
    pub date: String,
    pub selected: bool,
    pub snippet: Vec<Span>,
}

#[derive(Serialize)]
pub(crate) struct Span {
    pub text: String,
    pub matched: bool,
}

fn spans(text: &str, ranges: &[TextRange]) -> Vec<Span> {
    let mut ranges: Vec<_> = ranges
        .iter()
        .map(|r| r.start as usize..r.end as usize)
        .filter(|r| !r.is_empty() && text.get(r.clone()).is_some())
        .collect();
    ranges.sort_unstable_by_key(|r| r.start);
    let mut out = Vec::new();
    let mut pos = 0;
    let mut push = |s: &str, matched| {
        if !s.is_empty() {
            out.push(Span {
                text: s.replace(['\r', '\n', '\t'], " "),
                matched,
            });
        }
    };
    for r in ranges {
        if r.end <= pos {
            continue;
        }
        if r.start > pos {
            push(&text[pos..r.start], false);
        }
        push(&text[pos.max(r.start)..r.end], true);
        pos = r.end;
    }
    push(&text[pos..], false);
    // Keep the match in the first two lines even when the server cut a long
    // lead-in. Trim only unmarked text and always at a character boundary.
    if out.len() > 1
        && !out[0].matched
        && out[0].text.chars().count() > 48
        && let Some((start, _)) = out[0].text.char_indices().rev().nth(31)
        && start > 0
    {
        out[0].text.replace_range(..start, "…");
    }
    out
}

pub(crate) fn section(app: &HirdApp) -> Option<Section> {
    hub_find(app)?;
    let state = &app.client.state;
    let search = state
        .text_find
        .as_ref()
        .filter(|s| s.query == app.ui.search)?;
    let mut hits = Vec::new();
    let mut notes = Vec::new();
    let mut more = None;
    let mut searched = false;
    for (id, target) in &search.targets {
        let machine = state.target_name(id);
        if target.loading() {
            notes.push(format!("{machine} — searching…"));
        } else if let Some(reason) = &target.skipped {
            let why = match reason.as_str() {
                "offline" => "offline",
                "late" => "not searched: late",
                "unsupported" => "not searched: needs an update",
                _ => "search failed",
            };
            notes.push(format!("{machine} — {why}"));
        } else {
            searched = true;
        }
        if let Some(p) = &target.backfill
            && p.indexed < p.threads
        {
            notes.push(format!(
                "{machine} — indexing older history ({}/{})",
                p.indexed, p.threads
            ));
        }
        if target.cursor.is_some() {
            more = Some("Load more");
        }
        hits.extend(target.hits.iter().map(|h| (id, h)));
    }
    // Fractional seconds and offsets need chronological ordering across machines.
    hits.sort_by_cached_key(|(_, hit)| {
        std::cmp::Reverse(chrono::DateTime::parse_from_rfc3339(hit.at.as_str()).ok())
    });
    let now = app.now();
    let rows: Vec<_> = hits
        .into_iter()
        .filter_map(|(id, h)| {
            let key = ThreadKey::new(id.clone(), h.thread.clone());
            let title = &state.summary(&key)?.title;
            // A match can arrive before the summary reaches the hub cache.
            let title = if title.trim().is_empty() {
                key.thread.to_string()
            } else {
                title.clone()
            };
            Some(Row {
                id: key.address().to_string(),
                title,
                machine: state.target_name(id),
                date: time::secs(&h.at)
                    .map(|t| time::message_time(now, t, app.zone))
                    .unwrap_or_default(),
                selected: state.selected_thread() == Some(&key),
                key,
                snippet: spans(&h.snippet, &h.ranges),
            })
        })
        .collect();
    if rows.is_empty()
        && searched
        && more.is_none()
        && !search.targets.values().any(|t| t.loading())
    {
        notes.insert(0, "No conversation matches.".into());
    }
    Some(Section {
        heading: "In conversations",
        rows,
        notes,
        more,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view_controller::sidebar_view::{command, upkeep_search, view};
    use hird_core::attention::AttentionMap;
    use serde_json::json;

    #[test]
    fn invalid_boundaries_and_overlap_never_split_or_repeat_unicode() {
        let spans = spans(
            "🔎 café!",
            &[
                TextRange { start: 1, end: 4 },
                TextRange { start: 5, end: 10 },
                TextRange { start: 7, end: 10 },
                TextRange { start: 10, end: 99 },
            ],
        );
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[1].text, "café");
        assert!(spans[1].matched);
        assert_eq!(spans[2].text, "!");
        let long = format!("{}match", "é".repeat(80));
        let clipped = super::spans(
            &long,
            &[TextRange {
                start: 160,
                end: 165,
            }],
        );
        assert!(clipped[0].text.starts_with('…'));
        assert_eq!(clipped[1].text, "match");
    }

    #[test]
    fn pending_targets_have_separate_notes_until_their_results_arrive() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.search = "auth".into();
        app.client.find("auth");
        app.client.find_text("auth");
        let pending = section(&app).unwrap();
        assert!(pending.rows.is_empty());
        assert_eq!(pending.notes.len(), app.client.state.targets.len());
        assert!(pending.notes.iter().all(|s| s.ends_with("searching…")));
        app.pump_demo();
        let search = app.client.state.text_find.as_mut().unwrap();
        search
            .targets
            .get_mut(&hird_protocol::TargetId::new("staging"))
            .unwrap()
            .skipped = Some("unsupported".into());
        search
            .targets
            .get_mut(&hird_protocol::TargetId::new("legacy"))
            .unwrap()
            .skipped = Some("late".into());
        let ready = section(&app).unwrap();
        assert!(
            ready
                .notes
                .iter()
                .any(|s| s == "staging — not searched: needs an update")
        );
        assert!(
            ready
                .notes
                .iter()
                .any(|s| s == "legacy — not searched: late")
        );
    }

    #[test]
    fn conversation_frame_and_desktop_share_rows_and_paging() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        command(&mut app, &ctx, "sidebar.search", &json!({"text":"auth"})).unwrap();
        upkeep_search(&mut app);
        let snapshot = view(&app, &AttentionMap::compute(&app.client.state), 0);
        let frame = &snapshot["conversations"];
        let desktop = section(&app).unwrap();
        assert_eq!(frame, &json!(desktop));
        assert_eq!(frame["heading"], "In conversations");
        assert_eq!(frame["more"], "Load more");
        let row = &frame["rows"][0];
        for field in ["title", "date", "machine", "id"] {
            assert!(!row[field].as_str().unwrap().is_empty());
        }
        assert!(
            row["snippet"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["matched"] == true && s["text"] == "auth")
        );
        assert!(
            desktop
                .notes
                .iter()
                .any(|s| s.contains("staging — offline"))
        );
        assert!(
            desktop
                .notes
                .iter()
                .any(|s| s.contains("indexing older history"))
        );
        command(
            &mut app,
            &ctx,
            "sidebar.conversationsMore",
            &json!({"query":"old"}),
        )
        .unwrap();
        app.pump_demo();
        assert_eq!(section(&app).unwrap().rows.len(), desktop.rows.len());
        command(
            &mut app,
            &ctx,
            "sidebar.conversationsMore",
            &json!({"query":"auth"}),
        )
        .unwrap();
        app.pump_demo();
        assert!(section(&app).unwrap().rows.len() > desktop.rows.len());
    }
}
