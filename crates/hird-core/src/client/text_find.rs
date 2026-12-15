use super::{Call, Client, ThreadKey, hub_names};
use hird_protocol::{
    ItemId, TEXT_SEARCH_DEBOUNCE_MS, TEXT_SEARCH_PREFIX_MIN, TargetId, TextHit, TextHitKind,
    TextIndexProgress, TextRange, ThreadSummary, Timestamp, rpc::RpcId,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

/// One search box. Each machine can finish, fail or page independently.
#[derive(Clone, Debug, Default)]
pub struct TextFindState {
    /// As typed, so even editing a separator restarts the debounce.
    pub query: String,
    /// One wake at the end of a typing pause, if the last word is long enough.
    pub deadline: Option<Instant>,
    prefix: bool,
    /// The latest answer and outstanding request on each target.
    pub targets: BTreeMap<TargetId, TargetMatches>,
}

/// The pages accumulated for a single target.
#[derive(Clone, Debug, Default)]
pub struct TargetMatches {
    /// Newest match per thread.
    pub hits: Vec<TextHit>,
    /// Opaque hub cursor for the same target and prefix mode.
    pub cursor: Option<String>,
    /// Why this machine could not answer.
    pub skipped: Option<String>,
    /// Progress through older threads.
    pub backfill: Option<TextIndexProgress>,
    pending: Option<RpcId>,
}

impl TargetMatches {
    /// Waiting for a page.
    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    hits: Vec<Hit>,
    cursor: Option<String>,
    #[serde(default)]
    not_searched: Vec<Skipped>,
    #[serde(default)]
    backfill: Vec<Progress>,
}

#[derive(Deserialize)]
struct Hit {
    target: TargetId,
    thread: ThreadSummary,
    item: Option<ItemId>,
    kind: TextHitKind,
    at: Timestamp,
    snippet: String,
    #[serde(default)]
    ranges: Vec<TextRange>,
}

#[derive(Deserialize)]
struct Skipped {
    target: TargetId,
    reason: String,
}

#[derive(Deserialize)]
struct Progress {
    target: TargetId,
    #[serde(flatten)]
    counts: TextIndexProgress,
}

impl Client {
    /// Search immediately on edit. Call again at the returned deadline to expand the last word.
    pub fn find_text(&mut self, query: &str) -> Option<Instant> {
        self.find_text_at(query, Instant::now())
    }

    fn find_text_at(&mut self, query: &str, now: Instant) -> Option<Instant> {
        // Called on every frame: it reads first, since a mutable borrow of the state moves its
        // revision (`Tracked`) and the window's sidebar cache with it.
        if query.trim().is_empty() {
            if self.state.text_find.is_some() {
                self.state.text_find = None;
            }
            return None;
        }
        if let Some(search) = &self.state.text_find
            && search.query == query
        {
            if search.deadline.is_none_or(|at| at > now) {
                return search.deadline;
            }
            if let Some(search) = &mut self.state.text_find {
                search.deadline = None;
                search.prefix = true;
            }
        } else {
            let last = query
                .rsplit(|c: char| !c.is_alphanumeric())
                .find(|s| !s.is_empty())
                .unwrap_or("");
            self.state.text_find = Some(TextFindState {
                query: query.to_owned(),
                deadline: (last.chars().count() >= TEXT_SEARCH_PREFIX_MIN)
                    .then(|| now + Duration::from_millis(TEXT_SEARCH_DEBOUNCE_MS)),
                targets: self
                    .state
                    .targets
                    .iter()
                    .map(|t| (t.entry.id.clone(), TargetMatches::default()))
                    .collect(),
                prefix: false,
            });
        }
        self.request_text_pages(false);
        self.state.text_find.as_ref()?.deadline
    }

    /// Continue only machines with an outstanding cursor.
    pub fn find_text_more(&mut self) {
        self.request_text_pages(true);
    }

    fn request_text_pages(&mut self, more: bool) {
        let Some(mut search) = self.state.text_find.take() else {
            return;
        };
        for (target, matches) in &mut search.targets {
            let mut params =
                json!({"target": target, "query": search.query.trim(), "prefix": search.prefix});
            if more {
                let Some(cursor) = matches.cursor.take() else {
                    continue;
                };
                params["cursor"] = json!(cursor);
            } else {
                // Keep the whole-word hits visible until their replacement arrives.
                matches.cursor = None;
            }
            matches.skipped = None;
            let call = Call::FindText {
                target: target.clone(),
                id: RpcId::Number(self.next_id),
                more,
            };
            matches.pending = Some(self.request(hub_names::THREADS_FIND_TEXT, params, call));
        }
        self.state.text_find = Some(search);
    }

    pub(super) fn on_find_text(&mut self, target: &TargetId, id: &RpcId, more: bool, result: Value) {
        let Some(matches) = self
            .state
            .text_find
            .as_mut()
            .and_then(|s| s.targets.get_mut(target))
        else {
            return;
        };
        // Check before touching even the summary cache. Queries can repeat (A → B → A).
        if matches.pending.as_ref() != Some(id) {
            return;
        }
        matches.pending = None;
        matches.backfill = None;
        let Ok(page) = serde_json::from_value::<Page>(result) else {
            matches.skipped = Some("failed".into());
            return;
        };
        matches.skipped = page
            .not_searched
            .into_iter()
            .find(|s| &s.target == target)
            .map(|s| s.reason);
        if matches.skipped.is_some() {
            return;
        }
        matches.backfill = page
            .backfill
            .into_iter()
            .find(|p| &p.target == target)
            .map(|p| p.counts);
        matches.cursor = page.cursor;
        if !more {
            matches.hits.clear();
        }
        let mut new = Vec::new();
        for hit in page.hits {
            if &hit.target != target || matches.hits.iter().any(|h| h.thread == hit.thread.id) {
                continue;
            }
            matches.hits.push(TextHit {
                thread: hit.thread.id.clone(),
                item: hit.item,
                kind: hit.kind,
                at: hit.at,
                snippet: hit.snippet,
                ranges: hit.ranges,
            });
            new.push(hit.thread);
        }
        for summary in new {
            if !self
                .state
                .threads
                .contains_key(&ThreadKey::new(target.clone(), summary.id.clone()))
            {
                self.state.upsert_summary(target, summary);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{DemoHub, Scenario};
    use hird_protocol::ClientId;

    fn setup() -> (Client, DemoHub) {
        let hub = DemoHub::new(Scenario::Fleet, 1700000000);
        let mut client = Client::new(Box::new(hub.clone()), "test", ClientId::new("window"));
        client.pump();
        assert!(client.state.targets.len() > 1);
        (client, hub)
    }

    #[test]
    fn debounce_restarts_and_ignores_stale_pages_even_when_query_repeats() {
        let (mut client, hub) = setup();
        let now = Instant::now();
        let ms = Duration::from_millis;
        let count = || {
            hub.requests()
                .iter()
                .filter(|(_, m, _)| m == hub_names::THREADS_FIND_TEXT)
                .count()
        };
        let n = client.state.targets.len();
        assert_eq!(client.find_text_at("auth", now), Some(now + ms(300)));
        assert_eq!(count(), n);
        assert_eq!(client.find_text_at("auth téé", now + ms(10)), None);
        assert_eq!(
            client.find_text_at("auth", now + ms(20)),
            Some(now + ms(320))
        );
        client.find_text_at("auth", now + ms(319));
        assert_eq!(count(), 3 * n);
        assert!(
            hub.requests()
                .iter()
                .filter(|(_, m, _)| m == hub_names::THREADS_FIND_TEXT)
                .all(|(_, _, p)| p["prefix"] == false)
        );
        let target = TargetId::new("devbox");
        let stale = client.state.text_find.as_ref().unwrap().targets[&target]
            .pending
            .clone()
            .unwrap();
        assert_eq!(client.find_text_at("auth", now + ms(320)), None);
        client.find_text_at("auth", now + ms(330));
        assert_eq!(count(), 4 * n);
        assert_eq!(hub.requests().last().unwrap().2["prefix"], true);
        client.on_find_text(&target, &stale, false, Value::Null);
        assert!(client.state.text_find.as_ref().unwrap().targets[&target].loading());
        client.find_text("");
        client.pump();
        assert!(client.state.text_find.is_none());
    }

    #[test]
    fn only_targets_with_cursors_page_and_skips_survive() {
        let (mut client, hub) = setup();
        client.find_text("auth");
        client.pump();
        let targets = &client.state.text_find.as_ref().unwrap().targets;
        assert_eq!(
            targets[&TargetId::new("staging")].skipped.as_deref(),
            Some("offline")
        );
        assert_eq!(
            targets[&TargetId::new("gpu-box")]
                .backfill
                .as_ref()
                .unwrap()
                .indexed,
            37
        );
        let (id, first) = targets.iter().find(|(_, m)| m.cursor.is_some()).unwrap();
        let id = id.clone();
        let first = first.hits.clone();
        let pages = targets.values().filter(|m| m.cursor.is_some()).count();
        let before = hub.requests().len();
        client.find_text_more();
        client.find_text_more();
        client.pump();
        let requests = hub.requests();
        assert_eq!(requests.len(), before + pages);
        assert_eq!(requests[before].2["cursor"], "1");
        let targets = &client.state.text_find.as_ref().unwrap().targets;
        assert!(targets[&id].hits.starts_with(&first));
        assert!(targets[&id].hits.len() > first.len());
        assert!(targets[&TargetId::new("staging")].skipped.is_some());
    }
}
