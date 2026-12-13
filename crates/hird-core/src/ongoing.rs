//! One ongoing Android notification across independent hub controllers (P711).

use hird_protocol::attach::ActivityCounts;
use serde::Deserialize;
use serde_json::{Value, json};

const IDLE: &str = "Keeping your agents in reach";

#[derive(Deserialize)]
struct Hub {
    name: String,
    needs: usize,
    activity: Option<ActivityCounts>,
}

fn line(needs: usize, activity: ActivityCounts) -> String {
    let mut parts = Vec::new();
    if needs > 0 {
        parts.push(format!("{needs} need you"));
    }
    if activity.running > 0 {
        parts.push(format!("{} running", activity.running));
    }
    if activity.workers > 0 {
        let noun = if activity.workers == 1 {
            "worker"
        } else {
            "workers"
        };
        parts.push(format!("{} {noun} running", activity.workers));
    }
    if activity.unread > 0 {
        parts.push(format!("{} finished unread", activity.unread));
    }
    if parts.is_empty() {
        IDLE.into()
    } else {
        parts.join(" · ")
    }
}

/// The phone supplies the saved names and each controller's latest shell fields.
/// A hub that never sent activity still contributes its immediate attention count.
pub fn notification(entries: &str) -> Value {
    let hubs: Vec<Hub> = serde_json::from_str(entries).unwrap_or_default();
    let needs = hubs.iter().map(|h| h.needs).sum::<usize>();
    let mut total = ActivityCounts::default();
    let mut lines = Vec::new();
    let legacy = hubs.iter().all(|h| h.activity.is_none());
    for hub in &hubs {
        let a = hub.activity.unwrap_or_default();
        total.running += a.running;
        total.workers += a.workers;
        total.unread += a.unread;
        if hubs.len() > 1 && (!legacy || hub.needs > 0) {
            lines.push(format!("{} · {}", hub.name, line(hub.needs, a)));
        }
    }
    let (title, text) = if legacy && needs > 0 {
        (
            crate::display::tray_tooltip(needs),
            "Tap to open the next one".into(),
        )
    } else {
        ("HIRD".into(), line(needs, total))
    };
    json!({"title": title, "text": text, "lines": lines, "needs": needs})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_subset_in_priority_order() {
        let labels = [
            "2 need you",
            "3 running",
            "8 workers running",
            "4 finished unread",
        ];
        for mask in 0..16 {
            let value = |bit, n| if mask & bit != 0 { n } else { 0 };
            let text = line(
                value(1, 2),
                ActivityCounts {
                    running: value(2, 3),
                    workers: value(4, 8),
                    unread: value(8, 4),
                },
            );
            let parts: Vec<_> = labels
                .iter()
                .enumerate()
                .filter_map(|(i, s)| (mask & (1 << i) != 0).then_some(*s))
                .collect();
            assert_eq!(
                text,
                if mask == 0 {
                    IDLE.into()
                } else {
                    parts.join(" · ")
                }
            );
        }
    }

    #[test]
    fn combines_controllers_including_idle_and_legacy_hubs() {
        let hubs = json!([
            {"name":"Desk","needs":2,"activity":{"running":1,"workers":1,"unread":0}},
            {"name":"Lab","needs":0,"activity":{"running":2,"workers":7,"unread":4}},
            {"name":"Idle","needs":0,"activity":{"running":0,"workers":0,"unread":0}},
            {"name":"Old","needs":1}
        ]);
        let summary = notification(&hubs.to_string());
        assert_eq!(
            summary["text"],
            "3 need you · 3 running · 8 workers running · 4 finished unread"
        );
        assert_eq!(
            summary["lines"],
            json!([
                "Desk · 2 need you · 1 running · 1 worker running",
                "Lab · 2 running · 7 workers running · 4 finished unread",
                "Idle · Keeping your agents in reach",
                "Old · 1 need you"
            ])
        );
        assert_eq!(notification("[]")["text"], IDLE);
        assert_eq!(
            notification(&json!([hubs[3]]).to_string()),
            json!({"title":"HIRD · 1 need you","text":"Tap to open the next one","needs":1,"lines":[]})
        );
    }
}

#[cfg(test)]
mod projection_tests {
    use super::*;
    use crate::{ThreadKey, attention::AttentionMap, sidebar, state::AppState};
    use hird_protocol::{TargetId, ThreadId};

    #[test]
    fn sidebar_marks_and_worker_relationships_drive_the_counts() {
        let target = TargetId::new("here");
        let mut state = AppState::default();
        for (id, status, parent, unread) in [
            ("parent", "idle", None, false),
            ("worker", "running", Some("here/parent"), true),
            ("waiting", "waiting", None, false),
            ("read", "done", None, false),
            ("done", "done", None, true),
            ("idle", "idle", None, true),
            ("failed", "failed", Some("here/parent"), true),
            ("asking", "needsAttention", None, true),
        ] {
            let summary = serde_json::from_value(json!({
                "id":id, "instance":"fake", "title":"T", "cwd":"/w", "state":status,
                "control":"free", "originKind":"hird", "spawnedBy":parent, "reportsToParent":true,
                "createdAt":"2026-12-10T00:00:00Z", "updatedAt":"2026-12-10T00:00:00Z"
            }))
            .unwrap();
            state.upsert_summary(&target, summary);
            state
                .view
                .entry(ThreadKey::new(target.clone(), ThreadId::new(id)))
                .or_default()
                .unseen = unread;
        }
        assert_eq!(
            sidebar::activity_counts(&state, &AttentionMap::compute(&state)),
            ActivityCounts {
                running: 2,
                workers: 1,
                unread: 3
            }
        );
    }
}
