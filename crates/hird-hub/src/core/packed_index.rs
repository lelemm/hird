//! A full index listing for a window that asked for `packedIndex` (P619), served by the hub
//! from its cache, which its own sync and every `thread/updated` keep current.
//!
//! The listing is paged newest first, by bytes of the summaries before packing (the first page
//! of a remote window is small so that its list paints at once). Each page is
//! [`attach::PackedRows`] in the answer's `packed`, `changed` empty. A continuation token
//! (`hubpage:…`) names the snapshot's own token and the last row sent; the last page answers
//! with the snapshot's token, so the window's next incremental sync goes to the target from
//! there. A row that changes while the pages are read reaches the window as a live change; one
//! that is removed leaves no gap, because a page continues after the last row by order, not by
//! position.

use std::borrow::Cow;
use std::sync::Arc;

use hird_protocol::attach::{IndexRowsParams, IndexRowsResult};
#[cfg(test)]
use hird_protocol::{ThreadSummary, attach};
use hird_protocol::rpc::{ErrorCode, ErrorObject, RpcId};
use hird_protocol::{SyncToken, TargetId, ThreadSyncResult};
use serde_json::{Value, json};

use super::{ClientKey, Core, CoreEvent};

/// The token prefix of a continuation page the hub serves.
const HUB_PAGE: &str = "hubpage:";
/// A page's limit, before packing, when the window names none.
const PAGE_BYTES: usize = 512 * 1024;

fn cursor(token: &str) -> Option<(SyncToken, String, String)> {
    let (t0, updated, id): (String, String, String) = serde_json::from_str(token.strip_prefix(HUB_PAGE)?).ok()?;
    Some((SyncToken::new(t0), updated, id))
}

/// One page of `rows` (any order) after `after`, newest first: the reference that
/// [`crate::cache::Cache::threads_page`] answers from the cache's index.
#[cfg(test)]
pub(super) fn page(mut rows: Vec<ThreadSummary>, after: Option<(&str, &str)>, max_bytes: usize) -> (Vec<ThreadSummary>, bool) {
    rows.sort_by(|a, b| b.updated_at.as_str().cmp(a.updated_at.as_str()).then_with(|| a.id.as_str().cmp(b.id.as_str())));
    let start = after.map_or(0, |(updated, id)| {
        rows.iter().position(|r| (r.updated_at.as_str(), r.id.as_str()) != (updated, id)
            && (r.updated_at.as_str() < updated || (r.updated_at.as_str() == updated && r.id.as_str() > id)))
            .unwrap_or(rows.len())
    });
    let mut out = Vec::new();
    let mut bytes = 0;
    for r in rows.drain(start..) {
        let size = serde_json::to_vec(&r).map_or(0, |v| v.len());
        if !out.is_empty() && bytes + size > max_bytes {
            return (out, true);
        }
        bytes += size;
        out.push(r);
    }
    (out, false)
}

impl Core {
    /// Whether this `thread/sync` is a packed listing the hub serves.
    pub(super) fn serves_packed_sync(&self, client: ClientKey, target: &TargetId, params: &Value) -> bool {
        if !self.clients.get(&client).is_some_and(|c| c.packed_index) {
            return false;
        }
        let token = params.get("token").and_then(Value::as_str).unwrap_or_default();
        if token.starts_with(HUB_PAGE) {
            return true;
        }
        if !token.is_empty() {
            return false;
        }
        // The cache holds the whole index once the hub's own sync of this connection is done.
        match self.targets.get(target).and_then(|t| t.conn.as_ref()) {
            Some(conn) => conn.index_synced,
            None => self.targets.contains_key(target),
        }
    }

    pub(super) fn packed_sync(&mut self, client: ClientKey, rid: &RpcId, target: &TargetId, params: &Value) {
        let token = params.get("token").and_then(Value::as_str).unwrap_or_default().to_owned();
        let max_bytes = params.get("maxBytes").and_then(Value::as_u64).map_or(PAGE_BYTES, |n| usize::try_from(n).unwrap_or(PAGE_BYTES).max(1024));
        let stale = self.stale_instances.get(target).cloned().unwrap_or_default();
        let target = target.clone();
        let rid = rid.clone();
        self.worker.submit(move |s| {
            let result = (|| -> Result<Arc<[u8]>, String> {
                let continued = cursor(&token);
                let snapshot = match &continued {
                    Some((t0, _, _)) => t0.clone(),
                    None => s.cache.sync_token(&target).map_err(|e| e.to_string())?.unwrap_or_default(),
                };
                let page = s.cache.packed_page(
                    &target,
                    continued.as_ref().map(|(_, u, i)| (u.as_str(), i.as_str())),
                    max_bytes,
                ).map_err(|e| e.to_string())?;
                let next = match (page.more, &page.last) {
                    (true, Some((updated, id))) => SyncToken::new(format!("{HUB_PAGE}{}", json!([snapshot.as_str(), updated.as_str(), id.as_str()]))),
                    _ => snapshot,
                };
                let header = ThreadSyncResult {
                    changed: vec![],
                    removed: vec![],
                    token: next,
                    more: page.more,
                    full: continued.is_none(),
                    stale_instances: stale,
                };
                // Build the compact JSON-RPC response payload directly from the cached
                // `packed_json` bytes without constructing an intermediate `serde_json::Value`.
                #[derive(serde::Serialize)]
                struct RespPrefix<'a> {
                    id: &'a RpcId,
                    result: ThreadSyncResult,
                }
                let mut payload = Vec::with_capacity(page.packed_json.len() + 256);
                serde_json::to_writer(&mut payload, &RespPrefix { id: &rid, result: header }).map_err(|e| e.to_string())?;
                // Payload ends with `}}` (end of `result` object, end of response object).
                // Splice `,"packed":<packed_json>` inside `result`.
                if payload.ends_with(b"}}") {
                    payload.truncate(payload.len() - 2);
                    payload.extend_from_slice(b",\"packed\":");
                    payload.extend_from_slice(&page.packed_json);
                    payload.extend_from_slice(b"}}");
                }
                let mut frames = Vec::with_capacity(payload.len() + 5);
                if let Err(err) = hird_protocol::message_chunks::encode_into(&payload, Some(0), &mut frames) {
                    if matches!(err, hird_protocol::frame::FrameError::Oversize { .. }) {
                        frames.clear();
                        let response = hird_protocol::rpc::Message::Error {
                            id: Some(rid.clone()),
                            error: ErrorObject::new(ErrorCode::LimitExceeded, "result exceeds the attach message limit"),
                        };
                        hird_protocol::message_chunks::encode_into(&response.to_json(), None, &mut frames)
                            .map_err(|e| e.to_string())?;
                    } else {
                        return Err(err.to_string());
                    }
                }
                Ok(Arc::from(frames))
            })();
            match result {
                Ok(frames) => Some(CoreEvent::PreencodedReply { client, kind: Cow::Borrowed("reply"), frames }),
                Err(detail) => Some(CoreEvent::Reply { client, id: rid, outcome: Err(ErrorObject::new(ErrorCode::InternalError, detail)) }),
            }
        });
    }

    /// `hub/index/rows`: whole summaries from the cache.
    pub(super) fn index_rows(&self, client: ClientKey, rid: &RpcId, params: Value) -> Option<Result<Value, ErrorObject>> {
        let p: IndexRowsParams = match super::parse(params) { Ok(p) => p, Err(e) => return Some(Err(e)) };
        self.store_reply(client, rid, move |s| {
            let mut threads = Vec::new();
            for id in p.thread_ids.iter().take(500) {
                if let Some(t) = s.cache.thread_summary(&p.target, id).map_err(|e| e.to_string())? {
                    threads.push(t);
                }
            }
            serde_json::to_value(IndexRowsResult { threads }).map_err(|e| e.to_string())
        });
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, at: &str) -> ThreadSummary {
        serde_json::from_value(json!({ "id": id, "title": id, "instance": "fake", "cwd": "/w", "state": "idle",
            "control": "free", "originKind": "hird", "createdAt": at, "updatedAt": at })).unwrap()
    }

    #[test]
    fn pages_are_newest_first_and_continue_after_the_last_row_even_when_one_is_removed() {
        let rows = vec![row("a", "2026-01-01"), row("b", "2026-01-03"), row("c", "2026-01-02"), row("d", "2026-01-02")];
        let size = serde_json::to_vec(&rows[0]).unwrap().len();
        let (first, more) = page(rows.clone(), None, size * 2);
        assert_eq!(first.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["b", "c"]);
        assert!(more);
        // "b" is removed meanwhile: the next page still starts at "d".
        let rest: Vec<_> = rows.into_iter().filter(|r| r.id.as_str() != "b").collect();
        let (second, more) = page(rest, Some(("2026-01-02", "c")), size * 2);
        assert_eq!(second.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["d", "a"]);
        assert!(!more);
    }

    #[test]
    fn the_cache_pages_exactly_as_the_reference_from_any_cursor() {
        use hird_protocol::ThreadId;
        let dir = tempfile::tempdir().unwrap();
        let mut cache = crate::cache::Cache::open(&dir.path().join("cache.sqlite")).unwrap();
        let target = TargetId::new("t");
        // Ties on `updatedAt`, rows of different sizes, and another target's rows interleaved.
        let rows: Vec<ThreadSummary> = (0..200).map(|i| {
            let mut r = row(&format!("r{:03}", (i * 37) % 200), &format!("2026-01-{:02}", 1 + i % 9));
            r.title = "t".repeat(i % 50);
            r
        }).collect();
        cache.apply_index(&target, &rows, &[], &SyncToken::new("s1"), true).unwrap();
        let other: Vec<ThreadSummary> = (0..20).map(|i| row(&format!("o{i}"), "2026-01-05")).collect();
        cache.apply_index(&TargetId::new("u"), &other, &[], &SyncToken::new("s2"), true).unwrap();
        // A removed row may still be a cursor.
        let gone = rows[17].clone();
        cache.apply_index(&target, &[], &[ThreadId::new(gone.id.as_str())], &SyncToken::new("s3"), false).unwrap();
        let kept: Vec<ThreadSummary> = rows.iter().filter(|r| r.id != gone.id).cloned().collect();
        let mut cursors: Vec<Option<(String, String)>> = vec![None];
        cursors.extend(rows.iter().map(|r| Some((r.updated_at.as_str().to_owned(), r.id.as_str().to_owned()))));
        cursors.push(Some(("2026-01-05".into(), "r0999".into())));
        cursors.push(Some(("2027".into(), String::new())));
        for max in [1, 200, 2048, 64 * 1024] {
            for c in &cursors {
                let after = c.as_ref().map(|(u, i)| (u.as_str(), i.as_str()));
                assert_eq!(cache.threads_page(&target, after, max).unwrap(), page(kept.clone(), after, max), "{max} {c:?}");
            }
        }
    }

    /// Bytes of a fresh window's full listing, before and after P619, on a sample of real
    /// summaries: `HIRD_INDEX_SAMPLE=rows.json cargo test -p hird-hub --lib measure_packed -- --ignored --nocapture`
    /// (a JSON array of summaries, e.g. exported from a hub cache; nothing of it is kept).
    #[test]
    #[ignore = "measurement (P619): needs HIRD_INDEX_SAMPLE"]
    fn measure_packed_listing_bytes() {
        let Some(path) = std::env::var_os("HIRD_INDEX_SAMPLE") else { return };
        let rows: Vec<ThreadSummary> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let before: usize = rows.iter().map(|r| serde_json::to_vec(r).unwrap().len() + 1).sum();
        let capped: Vec<ThreadSummary> = rows.iter().cloned().map(|mut r| {
            if r.preview.chars().count() > 200 { r.preview = r.preview.chars().take(200).collect(); }
            r
        }).collect();
        let whole: usize = capped.iter().map(|r| serde_json::to_vec(r).unwrap().len() + 1).sum();
        let mut after = 0;
        let mut cursor: Option<(String, String)> = None;
        let mut first = true;
        loop {
            let (rows, more) = page(capped.clone(), cursor.as_ref().map(|(u, i)| (u.as_str(), i.as_str())), if first { 24 * 1024 } else { PAGE_BYTES });
            let packed = attach::pack_rows(&rows);
            after += serde_json::to_vec(&packed).unwrap().len() + 120;
            let back: Vec<ThreadSummary> = attach::unpack_rows(&packed).unwrap().into_iter().map(|v| serde_json::from_value(v).unwrap()).collect();
            for (i, (a, b)) in rows.iter().zip(&back).enumerate() {
                if packed.partial.contains(&(i as u32)) {
                    assert_eq!((&a.id, &a.title, &a.state, &a.git, &a.project, &a.repo, &a.worktree, &a.spawned_by, &a.updated_at),
                        (&b.id, &b.title, &b.state, &b.git, &b.project, &b.repo, &b.worktree, &b.spawned_by, &b.updated_at));
                } else {
                    assert_eq!(a, b, "a whole row comes back as it was");
                }
            }
            first = false;
            let Some(last) = rows.last() else { break };
            cursor = Some((last.updated_at.as_str().to_owned(), last.id.as_str().to_owned()));
            if !more { break; }
        }
        let pct = |n: usize| 100.0 * n as f64 / before as f64;
        println!("full listing of {} threads: before {before} B; capped preview {whole} B ({:.1}%); packed {after} B ({:.1}%)",
            rows.len(), pct(whole), pct(after));
    }
}
