//! Shared presentation of scheduled wakes in the chat.

use hird_protocol::attach::ConnectionStatus;
use hird_protocol::{Item, ItemBody, ItemId, NoticeKind, ThreadWake, WakeReason};

use crate::design::{radius, row, space, text, Type};
use crate::state::AppState;
use crate::time::{self, Zone};
use crate::ThreadKey;

pub const STOP: &str = "Stop";
pub const STOP_HELP: &str = "Stop scheduled wakes";
pub const OPEN_SCHEDULE_HELP: &str = "Go to the wake schedule";
pub const CARD_TITLE: Type = text::ROW_TITLE;
pub const CAPTION: Type = text::CAPTION;
pub const CARD_PAD_X: i8 = 12;
pub const CARD_PAD_Y: i8 = 6;
pub const CARD_RADIUS: f32 = radius::CARD;
pub const CLOCK: f32 = row::ICON;
pub const CLOCK_STROKE: f32 = 1.25;
pub const RULE: f32 = 1.0;
pub const GAP: f32 = space::S;
pub const CARD_SPACING: f32 = space::XS;
pub const TRANSCRIPT_HEIGHT: f32 = row::ONE;
/// One line of what a run's divider carries under it (a forge event's data, P627).
pub const DETAIL_LINE: f32 = row::ACTIVITY;
/// At most this many such lines are shown; the rest is in the thread's journal.
pub const DETAIL_LINES: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub title: String,
    pub timing: String,
    /// Seconds until the next change in the displayed countdown.
    pub repaint_after: Option<u64>,
}

#[derive(Debug)]
pub enum Row {
    Ended { label: String },
    Delivery { label: String, schedule: ItemId },
    /// A schedule's run (P627): "Started by schedule · Weekdays 08:00", a centred divider
    /// like a wake's, opening the schedule.
    ScheduleRun { label: String, schedule: hird_protocol::ScheduleId, details: Vec<String> },
}

/// The lines a schedule run's divider shows under it: its notice's body — for a forge run,
/// the event's data as the agent was given it (the repository, the title, the URL, the
/// commit, the failed checks), never the user's words. Empty lines dropped, at most
/// [`DETAIL_LINES`].
pub fn run_details(item: &Item) -> Vec<String> {
    let ItemBody::Notice(notice) = &item.body else { return Vec::new() };
    notice.body.as_deref().unwrap_or("").lines().map(str::trim).filter(|l| !l.is_empty())
        .take(DETAIL_LINES).map(str::to_owned).collect()
}

#[derive(Debug)]
pub enum Entry<'a> {
    Active(&'a str),
    Ended { id: &'a str, state: &'a str, total: u64, limit: bool },
    Delivery { id: &'a str, ordinal: u64, total: u64, has_schedule: bool, limit: bool },
    UncertainNotice(&'a str),
    /// A schedule's run divider (P627), by its schedule.
    ScheduleRun(&'a str),
}

/// The schedule is sticky for its entire lifetime, including the last woken turn.
pub fn sticky<'a>(state: &'a AppState, key: &ThreadKey) -> Option<&'a ThreadWake> {
    state.summary(key)?.wake.as_ref().filter(|_| state.hub.thread_wake)
}

pub fn can_stop(state: &AppState, key: &ThreadKey) -> bool {
    !state.hub.reconnecting && state.target(&key.target).is_some_and(|t| t.entry.state.status == ConnectionStatus::Connected)
}

pub fn ordinal(wake: &ThreadWake) -> u32 {
    let started = wake.total.saturating_sub(wake.remaining);
    if wake.next_fire_at.is_none() && !wake.queued {
        started.max(1)
    } else {
        started.saturating_add(1).min(wake.total)
    }
}

pub const WAITING: &str = "waiting for the next available turn";
pub const DELAY_FROM_TURN_END: &str = "Next delay starts when this turn ends";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Pending(i64),
    Waiting(Option<i64>),
    InProgress,
}

pub(crate) fn status(next_fire_at: Option<&hird_protocol::Timestamp>, queued: bool, now: i64) -> Status {
    let at = next_fire_at.and_then(time::secs);
    if queued || at.is_some_and(|at| at <= now) {
        Status::Waiting(at)
    } else {
        at.map_or(Status::InProgress, Status::Pending)
    }
}

/// How long until `at`, in words: `10 min`, `2 h`, `2 h 5 min`.
fn countdown(seconds: u64) -> String {
    let minutes = seconds.div_ceil(60);
    if minutes < 60 {
        format!("{minutes} min")
    } else if minutes % 60 == 0 {
        format!("{} h", minutes / 60)
    } else {
        format!("{} h {} min", minutes / 60, minutes % 60)
    }
}

/// The card of a wake HIRD keeps because the thread's usage limit stopped it (P630).
fn limit_card(wake: &ThreadWake, now: i64, zone: Zone) -> Card {
    match status(wake.next_fire_at.as_ref(), wake.queued, now) {
        Status::Pending(at) => {
            let seconds = at.saturating_sub(now).unsigned_abs();
            Card {
                title: format!("Resumes when the limit resets · {}", time::clock_in(at, zone)),
                timing: format!("in {}", countdown(seconds)),
                repaint_after: Some((seconds - 1) % 60 + 1),
            }
        }
        Status::Waiting(at) => Card {
            title: at.map_or_else(|| "Resumes when the limit resets".into(), |at| {
                format!("Resumes when the limit resets · {}", time::clock_in(at, zone))
            }),
            timing: format!("The limit has reset · {WAITING}"),
            repaint_after: None,
        },
        Status::InProgress => Card {
            title: "Resumed after the limit reset".into(),
            timing: "Ends with this turn".into(),
            repaint_after: None,
        },
    }
}

pub fn card(wake: &ThreadWake, now: i64, zone: Zone) -> Card {
    if wake.reason == Some(WakeReason::LimitReset) {
        return limit_card(wake, now, zone);
    }
    let status = status(wake.next_fire_at.as_ref(), wake.queued, now);
    let position = || format!("{} of {}", ordinal(wake), wake.total);
    if let Status::Waiting(at) = status {
        let timing = at.map_or_else(|| "Waiting for the next available turn".into(), |at| {
            format!("Due {} · {WAITING}", time::clock_in(at, zone))
        });
        return Card { title: format!("Wake scheduled · {}", position()), timing, repaint_after: None };
    }
    if let Status::Pending(at) = status {
        let seconds = at.saturating_sub(now).unsigned_abs();
        let countdown = countdown(seconds);
        let quantity = if wake.total > 1 { format!(" · {} times", wake.total) } else { String::new() };
        return Card {
            title: format!("Wake scheduled · in {countdown}{quantity}"),
            timing: format!("next {}", time::clock_in(at, zone)),
            repaint_after: Some((seconds - 1) % 60 + 1),
        };
    }
    Card {
        title: format!("Wake in progress · {}", position()),
        timing: if wake.remaining == 0 { "Schedule finishes when this turn ends" } else { DELAY_FROM_TURN_END }.into(),
        repaint_after: None,
    }
}

pub fn item_id(id: &str) -> ItemId {
    ItemId::new(format!("wake-schedule:{id}"))
}

/// Where the original schedule call was observed in the journal.
pub(crate) fn anchor(item: &Item) -> Option<Option<&str>> {
    let ItemBody::Notice(notice) = &item.body else { return None };
    let detail = notice.details.as_ref()?;
    if detail["type"] != "wakeSchedule" {
        return None;
    }
    let anchor = detail["anchor"].as_object()?;
    Some(anchor.get("afterItemId").and_then(serde_json::Value::as_str))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    Pinned { id: String, open_thread: bool },
    Transcript(ItemId),
}

/// Resolve a divider's schedule by its stable identity. Structured deliveries
/// have a card in history even when the loaded page starts after its original call.
pub fn destination(state: &AppState, key: &ThreadKey, delivery: &Item) -> Option<Destination> {
    let Entry::Delivery { id, has_schedule, .. } = entry(delivery)? else { return None };
    let schedule = item_id(id);
    if let Some(wake) = sticky(state, key).filter(|wake| wake.id == id) {
        return Some(Destination::Pinned { id: wake.id.clone(), open_thread: state.selected_thread() != Some(key) });
    }
    let transcript = state.transcripts.get(key)?;
    let exists = match transcript.item(&schedule) {
        Some(item) => matches!(entry(item), Some(Entry::Ended { .. })),
        None => has_schedule && transcript.older_cursor.is_some(),
    };
    exists.then_some(Destination::Transcript(schedule))
}

pub fn entry(item: &Item) -> Option<Entry<'_>> {
    let ItemBody::Notice(notice) = &item.body else { return None };
    if let Some(d) = &notice.details
        && let Some(id) = d["scheduleId"].as_str()
    {
        let limit = d["reason"].as_str() == Some("limitReset");
        match d["type"].as_str()? {
            "wakeSchedule" => {
                let state = d["state"].as_str()?;
                return match state {
                    "active" => Some(Entry::Active(id)),
                    "finished" | "stopped" | "replaced" | "uncertain" | "superseded" => Some(Entry::Ended { id, state, total: d["total"].as_u64()?, limit }),
                    _ => None,
                };
            }
            "wakeDelivery" if !id.is_empty() => return Some(Entry::Delivery {
                id, ordinal: d["ordinal"].as_u64()?, total: d["total"].as_u64()?, has_schedule: true, limit,
            }),
            "wakeUncertain" => return Some(Entry::UncertainNotice(id)),
            "scheduleRun" if !id.is_empty() => return Some(Entry::ScheduleRun(id)),
            _ => {}
        }
    }
    // Older deliveries have the identity and ordinal in their fallback notice.
    if notice.notice_kind == NoticeKind::Wake {
        let (id, _) = item.id.as_str().strip_prefix("m_wake_")?.rsplit_once('_')?;
        let mut parts = notice.text.strip_prefix("HIRD: Scheduled wake ")?.split_whitespace();
        let ordinal = parts.next()?.parse().ok()?;
        if parts.next()? == "of" {
            let total = parts.next()?.parse().ok()?;
            return Some(Entry::Delivery { id, ordinal, total, has_schedule: false, limit: false });
        }
    }
    None
}

pub fn row(item: &Item, zone: Zone) -> Option<Row> {
    match entry(item)? {
        Entry::Ended { state, limit: true, .. } => {
            let label = match state {
                "finished" => "Resumed after the limit reset",
                "stopped" => "Resume at the limit reset stopped",
                "replaced" => "Resume at the limit reset replaced",
                "superseded" => "Resume at the limit reset no longer needed — the thread went on",
                "uncertain" => "Resume at the limit reset ended — uncertain handoff",
                _ => return None,
            };
            Some(Row::Ended { label: label.into() })
        }
        Entry::Ended { state, total, .. } => {
            let label = match state {
                "finished" => format!("Wake schedule finished · {total} of {total}"),
                "stopped" => "Wake schedule stopped".into(),
                "replaced" => "Wake schedule replaced".into(),
                "uncertain" => "Wake schedule ended — uncertain handoff".into(),
                _ => return None,
            };
            Some(Row::Ended { label })
        }
        Entry::ScheduleRun(id) => {
            let ItemBody::Notice(notice) = &item.body else { return None };
            Some(Row::ScheduleRun { label: notice.text.clone(), schedule: hird_protocol::ScheduleId::new(id), details: run_details(item) })
        }
        Entry::Delivery { id, ordinal, total, limit, .. } => {
            let mut label = if limit { "Woken by HIRD · the limit reset".to_owned() } else { format!("Woken by HIRD · {ordinal} of {total}") };
            if let Some(at) = item.started_at.as_ref().or(item.completed_at.as_ref()).and_then(time::secs) {
                label.push_str(" · ");
                label.push_str(&time::clock_in(at, zone));
            }
            Some(Row::Delivery { label, schedule: item_id(id) })
        }
        _ => None,
    }
}

pub(crate) fn tool_schedule(item: &Item) -> Option<&str> {
    let ItemBody::ToolCall(tool) = &item.body else { return None };
    // The structured id first; the output text only for a call recorded before it existed.
    if let Some(id) = tool.wake_schedule_id.as_deref().filter(|id| !id.is_empty()) {
        return Some(id);
    }
    let wake_tool = tool.name.as_deref() == Some("hird.wake_me_in") || matches!(tool.title.as_str(), "hird.wake_me_in" | "hird: wake_me_in");
    if tool.tool != hird_protocol::ToolKind::Mcp || !wake_tool {
        return None;
    }
    let (_, tail) = tool.output.split_once("Wake schedule ID: ")?;
    tail.split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-').next().filter(|id| !id.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wake() -> ThreadWake {
        ThreadWake { id: "wake".into(), remaining: 3, total: 3, queued: false,
            next_fire_at: Some("2026-11-20T16:42:00Z".into()), reason: None }
    }

    #[test]
    fn limit_reset_card_and_rows() {
        let wake = ThreadWake { id: "limit".into(), remaining: 1, total: 1, queued: false,
            next_fire_at: Some("2026-11-20T16:42:00Z".into()), reason: Some(WakeReason::LimitReset) };
        let at = time::secs(wake.next_fire_at.as_ref().unwrap()).unwrap();
        let zone = Zone::new(0);
        assert_eq!(card(&wake, at - 2 * 3600 - 300, zone), Card {
            title: "Resumes when the limit resets · 16:42".into(), timing: "in 2 h 5 min".into(), repaint_after: Some(60),
        });
        assert_eq!(card(&wake, at, zone).timing, "The limit has reset · waiting for the next available turn");
        let running = ThreadWake { next_fire_at: None, ..wake };
        assert_eq!(card(&running, at, zone).title, "Resumed after the limit reset");
        for (state, expected) in [
            ("finished", "Resumed after the limit reset"),
            ("stopped", "Resume at the limit reset stopped"),
            ("superseded", "Resume at the limit reset no longer needed — the thread went on"),
        ] {
            let item = serde_json::from_value(serde_json::json!({
                "id": "wake-schedule:limit", "turnId": "t1", "status": "completed",
                "kind": "notice", "noticeKind": "info", "text": "Resumes when the limit resets",
                "details": { "type": "wakeSchedule", "scheduleId": "limit", "state": state, "total": 1, "reason": "limitReset" },
            })).unwrap();
            assert!(matches!(row(&item, zone), Some(Row::Ended { label }) if label == expected));
        }
        let delivery = serde_json::from_value(serde_json::json!({
            "id": "m_wake_limit_1", "turnId": "t2", "status": "completed", "startedAt": "2026-11-20T16:42:00Z",
            "kind": "notice", "noticeKind": "wake", "text": "HIRD: The usage limit ...",
            "details": { "type": "wakeDelivery", "scheduleId": "limit", "ordinal": 1, "total": 1, "reason": "limitReset" },
        })).unwrap();
        assert!(matches!(row(&delivery, zone), Some(Row::Delivery { label, .. }) if label == "Woken by HIRD · the limit reset · 16:42"));
    }

    #[test]
    fn card_countdown_and_quantity() {
        let mut wake = wake();
        let at = time::secs(wake.next_fire_at.as_ref().unwrap()).unwrap();
        let zone = Zone::new(0);
        assert_eq!(card(&wake, at - 600, zone), Card {
            title: "Wake scheduled · in 10 min · 3 times".into(), timing: "next 16:42".into(), repaint_after: Some(60),
        });
        wake.total = 1;
        wake.remaining = 1;
        assert_eq!(card(&wake, at - 591, zone), Card {
            title: "Wake scheduled · in 10 min".into(), timing: "next 16:42".into(), repaint_after: Some(51),
        });
        assert_eq!(card(&wake, at - 540, zone).title, "Wake scheduled · in 9 min");
    }

    #[test]
    fn card_while_waiting_and_during_the_last_turn() {
        let mut wake = wake();
        let at = time::secs(wake.next_fire_at.as_ref().unwrap()).unwrap();
        let zone = Zone::new(0);
        assert_eq!(card(&wake, at, zone), Card {
            title: "Wake scheduled · 1 of 3".into(), timing: "Due 16:42 · waiting for the next available turn".into(), repaint_after: None,
        });
        wake.queued = true;
        assert_eq!(card(&wake, at - 1, zone), card(&wake, at, zone));
        wake.next_fire_at = None;
        wake.queued = false;
        wake.remaining = 2;
        assert_eq!(card(&wake, at, zone), Card {
            title: "Wake in progress · 1 of 3".into(), timing: "Next delay starts when this turn ends".into(), repaint_after: None,
        });
        wake.remaining = 0;
        assert_eq!(card(&wake, at, zone), Card {
            title: "Wake in progress · 3 of 3".into(), timing: "Schedule finishes when this turn ends".into(), repaint_after: None,
        });
    }

    #[test]
    fn the_card_crosses_the_local_deadline_without_a_queue_update() {
        let mut wake = wake();
        wake.remaining = 2;
        let due = time::secs(wake.next_fire_at.as_ref().unwrap()).unwrap();
        let zone = Zone::new(-3 * 3600);
        let pending = card(&wake, due - 1, zone);
        assert_eq!(pending.timing, "next 13:42");
        assert_eq!(pending.repaint_after, Some(1));
        for now in [due, due + 60] {
            let waiting = card(&wake, now, zone);
            assert_eq!(waiting.title, "Wake scheduled · 2 of 3");
            assert_eq!(waiting.timing, "Due 13:42 · waiting for the next available turn");
            assert_eq!(waiting.repaint_after, None);
        }
    }

    #[test]
    fn a_late_schedule_outcome_is_inserted_after_the_original_call() {
        let item = |id, body: serde_json::Value| {
            let mut item = serde_json::json!({ "id": id, "turnId": "t", "status": "completed" });
            item.as_object_mut().unwrap().extend(body.as_object().unwrap().clone());
            serde_json::from_value::<Item>(item).unwrap()
        };
        let mut transcript = crate::transcript::Transcript::default();
        for id in ["call", "later"] {
            transcript.upsert(item(id, serde_json::json!({ "kind": "agentMessage", "text": id })), 1);
        }
        let outcome = item("wake-schedule:wake", serde_json::json!({
            "kind": "notice", "noticeKind": "info", "text": "Wake schedule stopped",
            "details": { "type": "wakeSchedule", "scheduleId": "wake", "state": "stopped", "total": 1,
                "anchor": { "afterItemId": "call" } },
        }));
        transcript.upsert(outcome.clone(), 2);
        transcript.upsert(outcome, 3);
        assert_eq!(transcript.items().iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), ["call", "wake-schedule:wake", "later"]);
        assert_eq!(transcript.index_of(&item_id("wake")), Some(1));
        assert_eq!(transcript.index_of(&ItemId::new("later")), Some(2));

        let mut cached = transcript.items().to_vec();
        cached.swap(1, 2);
        transcript.replace_all(cached, 4);
        assert_eq!(transcript.index_of(&item_id("wake")), Some(1));
        assert_eq!(transcript.index_of(&ItemId::new("later")), Some(2));
    }

    #[test]
    fn terminal_rows_and_delivery() {
        for (state, expected) in [
            ("finished", "Wake schedule finished · 3 of 3"),
            ("stopped", "Wake schedule stopped"),
            ("replaced", "Wake schedule replaced"),
            ("uncertain", "Wake schedule ended — uncertain handoff"),
        ] {
            let item = serde_json::from_value(serde_json::json!({
                "id": "wake-schedule:one", "turnId": "t1", "status": "completed",
                "kind": "notice", "noticeKind": "info", "text": "Wake schedule",
                "details": { "type": "wakeSchedule", "scheduleId": "one", "state": state, "total": 3 },
            })).unwrap();
            assert!(matches!(row(&item, Zone::new(0)), Some(Row::Ended { label }) if label == expected));
        }
        let delivery = serde_json::from_value(serde_json::json!({
            "id": "m_wake_one_3", "turnId": "t2", "status": "completed", "startedAt": "2026-11-20T16:42:00Z",
            "kind": "notice", "noticeKind": "wake", "text": "HIRD: Scheduled wake 1 of 3 requested by this thread.",
            "details": { "type": "wakeDelivery", "scheduleId": "one", "ordinal": 1, "total": 3 },
        })).unwrap();
        assert!(matches!(row(&delivery, Zone::new(0)), Some(Row::Delivery { label, schedule })
            if label == "Woken by HIRD · 1 of 3 · 16:42" && schedule == item_id("one")));
    }

    #[test]
    fn a_wake_call_gives_its_schedule_id_structured_first_then_from_its_output() {
        let call = |wire: serde_json::Value| -> Item {
            let mut v = serde_json::json!({ "id": "w", "turnId": "t", "kind": "toolCall", "status": "completed", "tool": "mcp", "title": "Woke" });
            v.as_object_mut().unwrap().extend(wire.as_object().unwrap().clone());
            serde_json::from_value(v).unwrap()
        };
        let structured = call(serde_json::json!({ "wakeScheduleId": "w_1", "output": "Wake schedule ID: other" }));
        assert_eq!(tool_schedule(&structured), Some("w_1"));
        let by_name = call(serde_json::json!({ "name": "hird.wake_me_in", "output": "Wake schedule ID: w-2." }));
        assert_eq!(tool_schedule(&by_name), Some("w-2"));
        let by_title = call(serde_json::json!({ "title": "hird: wake_me_in", "output": "Wake schedule ID: w3" }));
        assert_eq!(tool_schedule(&by_title), Some("w3"));
        // Another tool that happens to print the same words is not a wake.
        assert_eq!(tool_schedule(&call(serde_json::json!({ "output": "Wake schedule ID: w4" }))), None);
    }
}
