//! One fan-out for both attach and mesh. Only the store worker reads the cache.
//! Cursors are handles, so no caller can supply a raw target cursor or read buffered snippets.
use super::*;
use hird_protocol::{Address, SearchTextQuery, TextHit, TextIndexProgress, TextSearchParams, TextSearchResult};
use serde::Deserialize;
use std::collections::VecDeque;

const MESH_THREADS: u32 = 10;
const MESH_BYTES: u32 = 4096;
const WAIT: Duration = Duration::from_secs(1);
const MAX_CURSORS: usize = 256;

#[derive(Debug, Deserialize, PartialEq)]
pub(super) struct Params {
    query: String,
    #[serde(default)]
    prefix: bool,
    target: Option<TargetId>,
    cursor: Option<String>,
    /// Only threads of the project with this name, on every target (mesh only).
    #[serde(default)]
    project: Option<String>,
}

impl From<&SearchTextQuery> for Params {
    fn from(q: &SearchTextQuery) -> Self {
        Self {
            query: q.query.clone(),
            prefix: q.prefix,
            target: q.only_target.clone(),
            cursor: q.cursor.clone(),
            project: q.project.clone().filter(|p| !p.trim().is_empty()),
        }
    }
}

#[derive(Debug)]
pub(crate) enum Reply {
    Window(ClientKey, RpcId),
    Mesh(Address, u64, RpcId),
}

#[derive(PartialEq)]
enum Owner {
    Window(ClientKey),
    Agent(Address),
}

impl Reply {
    fn owner(&self) -> Owner {
        match self {
            Self::Window(client, _) => Owner::Window(*client),
            Self::Mesh(caller, ..) => Owner::Agent(caller.clone()),
        }
    }
}

#[derive(Default)]
struct Continuation {
    cursors: BTreeMap<TargetId, String>,
    // A full page from each target can exceed the mesh's combined page limit.
    buffered: Vec<(TargetId, TextHit)>,
    seen: HashSet<Key>,
}

struct Cursor {
    token: String,
    issued: Instant,
    params: Params,
    owner: Owner,
    next: Continuation,
}

#[derive(Default)]
pub(super) struct Searches {
    serial: u64,
    running: HashMap<u64, Search>,
    cursors: VecDeque<Cursor>,
}

struct Search {
    reply: Reply,
    params: Params,
    deadline: Instant,
    timer: Option<JoinHandle<()>>,
    waiting: HashSet<TargetId>,
    next: Continuation,
    missed: BTreeMap<TargetId, &'static str>,
    backfill: Vec<(TargetId, TextIndexProgress)>,
}

impl Searches {
    pub(super) fn expire(&mut self, now: Instant) {
        while self.cursors.front().is_some_and(|c| now.duration_since(c.issued) >= crate::find::CURSOR_TTL) {
            self.cursors.pop_front();
        }
    }

    fn resume(&mut self, params: &mut Params, owner: &Owner) -> Result<Continuation, ErrorObject> {
        let Some(token) = params.cursor.take() else {
            return Ok(Continuation::default());
        };
        let index = self
            .cursors
            .iter()
            .position(|c| c.token == token && c.params == *params && c.owner == *owner && c.issued.elapsed() < crate::find::CURSOR_TTL)
            .ok_or_else(|| err(ErrorCode::InvalidParams, "invalid or expired text search cursor"))?;
        Ok(self.cursors.remove(index).unwrap().next)
    }

    fn save(&mut self, params: Params, owner: Owner, next: Continuation) -> Option<String> {
        if next.cursors.is_empty() && next.buffered.is_empty() {
            return None;
        }
        while self.cursors.len() >= MAX_CURSORS {
            self.cursors.pop_front();
        }
        let token = new_id("text");
        self.cursors.push_back(Cursor {
            token: token.clone(),
            issued: Instant::now(),
            owner,
            params,
            next,
        });
        Some(token)
    }
}

impl Continuation {
    fn page(&mut self, mesh: bool) -> Vec<(TargetId, TextHit)> {
        // UTC timestamps can have different fractional precision.
        self.buffered.sort_by_cached_key(|(target, hit)| {
            (
                std::cmp::Reverse(chrono::DateTime::parse_from_rfc3339(hit.at.as_str()).ok()),
                target.clone(),
                hit.thread.clone(),
            )
        });
        let mut page = Vec::new();
        let mut bytes = 0;
        for (target, hit) in std::mem::take(&mut self.buffered) {
            let key = (target.clone(), hit.thread.clone());
            if self.seen.contains(&key) {
                continue;
            }
            if mesh && (!self.buffered.is_empty() || page.len() == MESH_THREADS as usize || bytes + hit.snippet.len() > MESH_BYTES as usize) {
                self.buffered.push((target, hit));
                continue;
            }
            self.seen.insert(key);
            bytes += hit.snippet.len();
            page.push((target, hit));
        }
        page
    }
}

impl Core {
    pub(super) fn search_text(&mut self, mut params: Params, reply: Reply) {
        if params.query.trim().is_empty() || params.query.len() > hird_protocol::TEXT_SEARCH_QUERY_MAX {
            self.reply_text(reply, Err(err(ErrorCode::InvalidParams, "search needs 1–256 bytes of text")));
            return;
        }
        let first = params.cursor.is_none();
        let next = match self.searches.resume(&mut params, &reply.owner()) {
            Ok(next) => next,
            Err(e) => return self.reply_text(reply, Err(e)),
        };
        let mesh = matches!(reply, Reply::Mesh(..));
        let mut search = Search {
            reply,
            params,
            next,
            waiting: HashSet::new(),
            missed: BTreeMap::new(),
            backfill: Vec::new(),
            deadline: Instant::now() + WAIT,
            timer: None,
        };
        self.searches.serial += 1;
        let serial = self.searches.serial;
        let targets: BTreeSet<_> = if first {
            match &search.params.target {
                Some(id) => [id.clone()].into(),
                None => self.targets.keys().cloned().collect(),
            }
        } else {
            search
                .next
                .cursors
                .keys()
                .chain(search.next.buffered.iter().map(|(t, _)| t))
                .cloned()
                .collect()
        };
        for id in targets {
            let reason = match self.targets.get_mut(&id).and_then(Target::ready_conn) {
                None => Some("offline"),
                Some(c)
                    if !c
                        .session
                        .features()
                        .is_some_and(|f| f.allows(&hird_protocol::Capability::TextSearch)) =>
                {
                    Some("unsupported")
                }
                _ => None,
            };
            if let Some(reason) = reason {
                search.next.buffered.retain(|(t, _)| t != &id);
                search.next.cursors.remove(&id);
                search.missed.insert(id, reason);
                continue;
            }
            // Exhaust the previous target page before requesting another one.
            if search.next.buffered.iter().any(|(t, _)| t == &id) {
                continue;
            }
            let request = TextSearchParams {
                query: search.params.query.clone(),
                prefix: search.params.prefix,
                cursor: search.next.cursors.remove(&id),
                max_threads: Some(if mesh {
                    MESH_THREADS
                } else {
                    hird_protocol::TEXT_SEARCH_THREADS_MAX
                }),
                max_bytes: mesh.then_some(MESH_BYTES),
                deadline_ms: Some(700),
            };
            if self.send::<methods::SearchText>(&id, &request, Pending::TextSearch(serial)) {
                self.flush(&id);
                search.waiting.insert(id);
            } else {
                search.missed.insert(id, "failed");
            }
        }
        if search.waiting.is_empty() {
            self.finish_text(search);
        } else {
            let tx = self.tx.clone();
            let deadline = search.deadline;
            search.timer = Some(tokio::spawn(async move {
                tokio::time::sleep_until(deadline.into()).await;
                let _ = tx.send(CoreEvent::TextDeadline(serial));
            }));
            self.searches.running.insert(serial, search);
        }
    }

    pub(super) fn text_answer(&mut self, serial: u64, target: &TargetId, page: Option<TextSearchResult>) {
        let Some(search) = self.searches.running.get_mut(&serial) else {
            return;
        };
        search.waiting.remove(target);
        if Instant::now() >= search.deadline {
            search.missed.insert(target.clone(), "late");
        } else if let Some(page) = page {
            let mesh = matches!(search.reply, Reply::Mesh(..));
            let limit = if mesh {
                MESH_THREADS as usize
            } else {
                hird_protocol::TEXT_SEARCH_THREADS_MAX as usize
            };
            let bytes = if mesh {
                MESH_BYTES as usize
            } else {
                hird_protocol::TEXT_SEARCH_BYTES_DEFAULT as usize
            };
            if page.hits.len() > limit || page.hits.iter().map(|h| h.snippet.len()).sum::<usize>() > bytes {
                search.missed.insert(target.clone(), "failed");
            } else {
                if let Some(cursor) = page.cursor {
                    search.next.cursors.insert(target.clone(), cursor);
                }
                if let Some(progress) = page.backfill {
                    search.backfill.push((target.clone(), progress));
                }
                search.next.buffered.extend(page.hits.into_iter().map(|hit| (target.clone(), hit)));
            }
        } else {
            search.missed.insert(target.clone(), "failed");
        }
        if search.waiting.is_empty() {
            let search = self.searches.running.remove(&serial).unwrap();
            self.finish_text(search);
        }
    }

    pub(super) fn text_deadline(&mut self, serial: u64) {
        let Some(mut search) = self.searches.running.remove(&serial) else {
            return;
        };
        for target in search.waiting.drain() {
            if let Some(conn) = self.targets.get_mut(&target).and_then(Target::ready_conn)
                && let Some(id) = conn
                    .pending
                    .iter()
                    .find_map(|(id, p)| matches!(p, Pending::TextSearch(n) if *n == serial).then(|| id.clone()))
            {
                conn.session.abandon_request(&id);
                conn.pending.remove(&id);
            }
            search.missed.insert(target, "late");
        }
        self.finish_text(search);
    }

    fn finish_text(&mut self, mut search: Search) {
        if let Some(timer) = search.timer {
            timer.abort();
        }
        let reply = search.reply;
        let mesh = matches!(reply, Reply::Mesh(..));
        let hits = search.next.page(mesh);
        let project = search.params.project.clone();
        let cursor = self.searches.save(search.params, reply.owner(), search.next);
        let names: HashMap<_, _> = self.targets.iter().map(|(id, t)| (id.clone(), t.def.name.clone())).collect();
        self.worker.submit(move |s| {
            // `search_threads`' `project`: keep the page's threads of that project's registrations
            // on every target (cross-machine-projects). A page may then hold fewer than ten.
            let only: Option<HashSet<(TargetId, hird_protocol::ProjectId)>> = project.as_deref().map(|name| {
                let fleet: Vec<_> = names
                    .iter()
                    .map(|(id, n)| crate::mesh::TargetProjects {
                        target: id.clone(),
                        name: n.clone(),
                        reachable: true,
                        projects: s.cache.projects(id).unwrap_or_default(),
                    })
                    .collect();
                crate::mesh::registrations_named(&fleet, name).into_iter().collect()
            });
            let rows = hits.into_iter().filter_map(|(target, hit)| {
                // An adopted or just-created thread can precede its index update. No invented
                // provider, path, or write access. Use the match time for both required dates.
                let summary = s.cache.thread_summary(&target, &hit.thread).ok().flatten().unwrap_or_else(|| {
                    serde_json::from_value(json!({
                        "id": hit.thread, "instance": "", "title": "", "cwd": "", "state": "unknown",
                        "control": "unknown", "originKind": "unknown", "createdAt": hit.at, "updatedAt": hit.at,
                    }))
                    .expect("minimal summary")
                });
                if let Some(only) = &only {
                    let project = summary.project.as_ref().and_then(|p| p.id.clone());
                    if !project.is_some_and(|p| only.contains(&(target.clone(), p))) {
                        return None;
                    }
                }
                Some((target, summary, hit))
            });
            let result = if mesh {
                to_value(&hird_protocol::MeshQueryResult::SearchText(crate::mesh::text_reply(
                    rows,
                    cursor,
                    search.missed,
                    &names,
                )))
            } else {
                let hits: Vec<_> = rows
                    .map(|(target, thread, h)| {
                        let mut row = to_value(&h);
                        row["target"] = json!(target);
                        row["thread"] = to_value(&thread);
                        row
                    })
                    .collect();
                let missed: Vec<_> = search
                    .missed
                    .into_iter()
                    .map(|(t, reason)| json!({"target":t, "reason":reason}))
                    .collect();
                let backfill: Vec<_> = search
                    .backfill
                    .into_iter()
                    .map(|(t, p)| json!({"target":t, "indexed":p.indexed, "threads":p.threads}))
                    .collect();
                let mut page = json!({"hits":hits, "notSearched":missed, "backfill":backfill});
                if let Some(c) = cursor {
                    page["cursor"] = json!(c);
                }
                page
            };
            Some(CoreEvent::TextReady { reply, result })
        });
    }

    pub(super) fn reply_text(&mut self, reply: Reply, outcome: Result<Value, ErrorObject>) {
        match reply {
            Reply::Window(client, id) => self.reply(client, id, outcome),
            Reply::Mesh(caller, generation, id) => {
                if let Some(target) = caller.target() {
                    self.respond_peer(&target, generation, id, names::MESH_QUERY, outcome);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_observes_fractional_seconds_and_the_combined_utf8_budget() {
        let mut next = Continuation::default();
        for (name, at, n) in [("a", "01Z", 1200), ("b", "01.100Z", 1000), ("c", "00Z", 1)] {
            let hit = serde_json::from_value(json!({
                "thread":"same-id", "kind":"agent", "snippet":"é".repeat(n),
                "at":format!("2026-12-01T00:00:{at}"),
            }))
            .unwrap();
            next.buffered.push((TargetId::new(name), hit));
        }
        let first = next.page(true);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].0.as_str(), "b");
        let rest = next.page(true);
        assert_eq!(rest.len(), 2);
        assert_eq!(rest[0].0.as_str(), "a");
    }

    #[test]
    fn cursors_are_bound_to_the_caller_and_round_trip_target_tokens() {
        let params = || Params {
            query: "test".into(),
            prefix: false,
            target: None,
            cursor: None,
            project: None,
        };
        let mut pager = Searches::default();
        let mut next = Continuation::default();
        let target = TargetId::new("alpha");
        next.cursors.insert(target.clone(), "opaque".into());
        let token = pager.save(params(), Owner::Window(1), next);
        let resume = || Params {
            cursor: token.clone(),
            ..params()
        };
        assert!(pager.resume(&mut resume(), &Owner::Window(2)).is_err());
        let next = pager.resume(&mut resume(), &Owner::Window(1)).unwrap();
        assert_eq!(next.cursors[&target], "opaque");
        assert!(pager.resume(&mut resume(), &Owner::Window(1)).is_err());
    }
}
