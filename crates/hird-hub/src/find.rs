//! Finding a thread across every target, over the cached thread index
//! (docs/10-agent-mesh.md, `find_thread`): by id first, then by a fuzzy title match.
//!
//! - A query that **looks like an id** is tried as one: the HIRD thread id, the harness's own
//!   conversation id (`nativeId`), or an address (`target/thread`). A full match wins; otherwise
//!   every thread one of whose ids starts with the query (at least [`MIN_PREFIX`] characters) is
//!   a candidate. Several candidates are all returned, marked ambiguous — never a guess.
//! - Otherwise (or when no id matches) titles are matched word by word, tolerating partial
//!   words and typos ("ci integ" finds "CI integration"), ranked by match quality, then by
//!   recency.
//!
//! Results are **paged**: one page of at most [`PAGE_MAX`], the total number of matches, and a
//! cursor for the next page. A cursor is bound to the query and to a snapshot of the matching
//! ids taken on the first call, so paging through an index that changes meanwhile neither
//! repeats nor skips a thread (a thread removed meanwhile is left out; its place is not
//! filled). Cursors expire after [`CURSOR_TTL`].
//!
//! The matching ([`rank`]) is pure: no I/O, so the window, the hub, and the mesh can all use it.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use hird_protocol::{Address, TargetId, ThreadId, ThreadState, ThreadSummary};

/// The shortest id prefix that is matched.
pub const MIN_PREFIX: usize = 4;
/// The default and the largest page.
pub const PAGE_MAX: usize = 10;
/// How long a cursor stays valid.
pub const CURSOR_TTL: Duration = Duration::from_secs(5 * 60);
/// At most this many cursors are kept; the oldest go first.
const MAX_CURSORS: usize = 256;

/// `hub/threads/find` params.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindParams {
    /// An id, an id prefix, an address, or words of a title.
    pub query: String,
    /// Only threads of this target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<TargetId>,
    /// Only threads in this state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ThreadState>,
    /// Page size (default and largest: [`PAGE_MAX`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// The cursor of a previous page; then the other fields must be the same as on the first
    /// call (they are ignored).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// How a result matched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MatchKind {
    /// The HIRD thread id.
    Id,
    /// The harness's own conversation id.
    NativeId,
    /// The address.
    Address,
    /// The title.
    Title,
}

/// One result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundThread {
    /// Its target.
    pub target: TargetId,
    /// Its address.
    pub address: Address,
    /// How it matched.
    pub matched: MatchKind,
    /// Whether the id matched in full (rather than by prefix).
    pub exact: bool,
    /// Match quality, 0–1 (1 for an id).
    pub score: f64,
    /// The summary, as cached.
    pub thread: ThreadSummary,
}

/// Every match, best first (the pure part).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ranked {
    /// Best first.
    pub results: Vec<FoundThread>,
    /// The query was an id prefix that matched several threads.
    pub ambiguous: bool,
}

/// `hub/threads/find` result: one page.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindResult {
    /// This page, best first.
    pub results: Vec<FoundThread>,
    /// How many threads matched in all (as of the first page).
    pub total: u32,
    /// The query was an id prefix that matched several threads: these are candidates, and
    /// none of them should be taken as the answer.
    pub ambiguous: bool,
    /// The next page, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Which targets could not be searched, for mesh callers of this pager.
    #[serde(skip)]
    pub(crate) unanswered: Vec<TargetId>,
}

/// Whether a query should be tried as an id first: one token, long enough, and shaped like an
/// id (a digit, or one of `_ - / : .`).
pub fn looks_like_id(query: &str) -> bool {
    let q = query.trim();
    q.len() >= MIN_PREFIX
        && !q.chars().any(char::is_whitespace)
        && q.chars().any(|c| c.is_ascii_digit() || matches!(c, '_' | '-' | '/' | ':' | '.'))
}

/// Whether a query looks like a whole id (worth asking the targets for when no index has it):
/// one token of at least 8 characters of letters, digits, `_`, `-`, `:` or `.`, with a digit.
/// A HIRD thread id, a harness's conversation id (a UUID), or an address.
pub fn looks_like_exact_id(query: &str) -> bool {
    let q = query.trim();
    q.len() >= 8
        && q.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':' | '.' | '/'))
        && q.chars().any(|c| c.is_ascii_digit())
}

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// Bounded Levenshtein distance: returns `Some(d)` if the edit distance is `<= max`, else `None`.
fn distance_bounded<T: PartialEq>(a: &[T], b: &[T], max: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    // Words are short: the two rows live on the stack unless one is very long.
    let mut stack = [0usize; 2 * 64];
    let mut heap = Vec::new();
    let rows: &mut [usize] = if b.len() < 64 {
        &mut stack[..2 * (b.len() + 1)]
    } else {
        heap.resize(2 * (b.len() + 1), 0);
        &mut heap
    };
    let (mut prev, mut cur) = rows.split_at_mut(b.len() + 1);
    for (j, p) in prev.iter_mut().enumerate() {
        *p = j;
    }
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        let mut row_min = cur[0];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            let v = (prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1);
            cur[j + 1] = v;
            if v < row_min {
                row_min = v;
            }
        }
        if row_min > max {
            return None;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    let d = prev[b.len()];
    (d <= max).then_some(d)
}

/// The smaller of the distances from `q` to the whole of `t` and to its first `q.len()`
/// characters, if at most `allowed`; with which it was (`true`: the whole word).
fn typo<T: PartialEq>(q: &[T], t: &[T], allowed: usize) -> Option<(usize, bool)> {
    // The whole word's distance is at least the difference in length; when `t` is not longer,
    // the prefix is the whole word.
    if t.len() <= q.len() && q.len() - t.len() > allowed {
        return None;
    }
    let whole = distance_bounded(q, t, allowed);
    if t.len() <= q.len() {
        return whole.map(|d| (d, true));
    }
    let prefix_bound = whole.map_or(allowed, |w| w.min(allowed));
    let prefix = distance_bounded(q, &t[..q.len()], prefix_bound);
    match (whole, prefix) {
        (Some(w), Some(p)) if p < w => Some((p, false)),
        (Some(w), _) => Some((w, true)),
        (None, Some(p)) => Some((p, false)),
        (None, None) => None,
    }
}

struct QueryWord {
    text: String,
    char_len: usize,
    allowed: usize,
    is_ascii: bool,
}

impl QueryWord {
    fn new(text: String) -> Self {
        let is_ascii = text.is_ascii();
        let char_len = if is_ascii { text.len() } else { text.chars().count() };
        let allowed = match char_len {
            0..=3 => 0,
            4..=6 => 1,
            _ => 2,
        };
        Self { text, char_len, allowed, is_ascii }
    }
}

/// How well one pre-analyzed query word matches one lowercased title word, 0–1.
fn word_score_pre(q: &QueryWord, t: &str) -> f64 {
    if q.text == t {
        return 1.0;
    }
    if t.starts_with(q.text.as_str()) {
        // A longer covered share of the word scores higher.
        let t_len = if t.is_ascii() { t.len() } else { t.chars().count() };
        return 0.8 + 0.15 * (q.char_len as f64 / t_len as f64);
    }
    if q.char_len >= 3 && t.contains(q.text.as_str()) {
        return 0.7;
    }
    if q.allowed == 0 {
        return 0.0;
    }
    // A typo in the whole word, or in the part of it the user has typed so far.
    let found = if q.is_ascii && t.is_ascii() {
        typo(q.text.as_bytes(), t.as_bytes(), q.allowed)
    } else {
        typo(&q.text.chars().collect::<Vec<_>>(), &t.chars().collect::<Vec<_>>(), q.allowed)
    };
    let Some((d, whole)) = found else { return 0.0 };
    let base = if whole { 0.65 } else { 0.55 };
    base - 0.1 * (d as f64 - 1.0)
}

/// How well a query matches a title, 0–1; 0 when some query word matches nothing.
pub fn title_score(query: &str, title: &str) -> f64 {
    TitleQuery::new(query).score(title)
}

#[cfg(test)]
fn word_score(q: &str, t: &str) -> f64 {
    word_score_pre(&QueryWord::new(q.to_owned()), t)
}

/// A query's words, split once for scoring many titles.
pub(crate) struct TitleQuery(Vec<QueryWord>);

impl TitleQuery {
    pub(crate) fn new(query: &str) -> Self {
        Self(words(query).into_iter().map(QueryWord::new).collect())
    }

    fn score_slices(&self, t: &[&str]) -> f64 {
        let q = &self.0;
        if q.is_empty() || t.is_empty() {
            return 0.0;
        }
        let mut total = 0.0;
        let mut stack_used = [false; 64];
        let mut heap_used = Vec::new();
        let used: &mut [bool] = if t.len() <= stack_used.len() {
            &mut stack_used[..t.len()]
        } else {
            heap_used.resize(t.len(), false);
            &mut heap_used
        };
        for qw in q {
            let mut best = (0.0, None);
            for (i, tw) in t.iter().enumerate() {
                let s = word_score_pre(qw, tw) - if used[i] { 0.2 } else { 0.0 };
                if s > best.0 {
                    best = (s, Some(i));
                }
            }
            let (s, at) = best;
            if s <= 0.0 {
                return 0.0;
            }
            if let Some(i) = at {
                used[i] = true;
            }
            total += s;
        }
        let mut score = total / q.len() as f64;
        // The query's words in the title's order, from its start, are a slightly better match.
        if t.first().is_some_and(|w| word_score_pre(&q[0], w) > 0.0) {
            score += 0.02;
        }
        score.min(1.0)
    }

    /// [`title_score`] of this query.
    pub(crate) fn score(&self, title: &str) -> f64 {
        if self.0.is_empty() || title.is_empty() {
            return 0.0;
        }
        if title.is_ascii() && title.len() <= 256 {
            let mut buf = [0u8; 256];
            let bytes = title.as_bytes();
            for (dst, &src) in buf[..bytes.len()].iter_mut().zip(bytes) {
                *dst = src.to_ascii_lowercase();
            }
            let lower = std::str::from_utf8(&buf[..bytes.len()]).unwrap_or("");
            let mut slices = [""; 64];
            let mut count = 0;
            let mut overflow = false;
            for w in lower.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()) {
                if count < slices.len() {
                    slices[count] = w;
                    count += 1;
                } else {
                    overflow = true;
                    break;
                }
            }
            if !overflow {
                return self.score_slices(&slices[..count]);
            }
        }
        let owned = words(title);
        let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
        self.score_slices(&refs)
    }
}

/// Whether `"{target}/{id}"` starts with `prefix` without allocating.
fn address_starts_with(target: &str, id: &str, prefix: &str) -> bool {
    if prefix.len() <= target.len() {
        return target.starts_with(prefix);
    }
    let Some(rest) = prefix.strip_prefix(target) else { return false };
    let Some(rest) = rest.strip_prefix('/') else { return false };
    id.starts_with(rest)
}

/// Whether `"{target}/{id}"` equals `query` without allocating.
fn address_eq(target: &str, id: &str, query: &str) -> bool {
    let Some(rest) = query.strip_prefix(target) else { return false };
    rest.strip_prefix('/') == Some(id)
}

/// Which cached rows a search needs, decided from a row's id, conversation id, title and state
/// before its whole summary is read (the hub reads thousands per search). A first page keeps
/// every row [`rank`] could return — every id match and every title match, so `rank` over the
/// kept rows answers exactly as over all of them; a cursor's page keeps the rows it shows.
#[cfg(test)]
pub(crate) struct Wanted {
    query: String,
    target: Option<TargetId>,
    state: Option<ThreadState>,
    id_like: bool,
    title: TitleQuery,
    keys: Option<std::collections::HashSet<(TargetId, ThreadId)>>,
}

#[cfg(test)]
impl Wanted {
    /// For `params`; a cursor's rows are those `pager` will show for it at `now`.
    pub(crate) fn new(params: &FindParams, pager: &Pager, now: Instant) -> Self {
        let query = params.query.trim().to_owned();
        let keys = params.cursor.as_ref().map(|_| pager.cursor_rows(params, now).into_iter().collect());
        Self {
            id_like: looks_like_id(&query),
            title: TitleQuery::new(&query),
            query,
            target: params.target.clone(),
            state: params.state.clone(),
            keys,
        }
    }

    /// Whether this row is needed.
    pub(crate) fn keeps(&self, target: &TargetId, id: &str, native_id: Option<&str>, title: &str, state: &str) -> bool {
        if let Some(keys) = &self.keys {
            return keys.contains(&(target.clone(), ThreadId::new(id)));
        }
        if self.target.as_ref().is_some_and(|t| t != target) || self.state.as_ref().is_some_and(|s| s.as_str() != state) {
            return false;
        }
        if self.query.is_empty() {
            return false;
        }
        if self.id_like {
            let q = self.query.as_str();
            if id.starts_with(q)
                || native_id.is_some_and(|n| !n.is_empty() && n.starts_with(q))
                || address_starts_with(target.as_str(), id, q)
            {
                return true;
            }
        }
        self.title.score(title) > 0.0
    }
}

/// One pre-ranked match before full `ThreadSummary` hydration (only the returned page is loaded).
pub(crate) type RankedHit = (TargetId, ThreadId, MatchKind, bool, f64);

/// Compact per-thread metadata kept in the hub's in-memory search index.
#[derive(Debug)]
struct IndexedRow {
    id: ThreadId,
    native_id: Option<String>,
    state: String,
    updated_at: String,
    word_ids: Box<[u32]>,
}

/// Per-target inverted word index over cached thread titles, ids, and states.
/// Gives exact parity with [`rank`] without scanning or deserializing SQLite JSON rows.
#[derive(Debug, Default)]
pub(crate) struct TargetSearchIndex {
    rows: Vec<Option<IndexedRow>>,
    by_id: HashMap<ThreadId, u32>,
    vocab: Vec<String>,
    vocab_map: HashMap<String, u32>,
    postings: Vec<Vec<u32>>,
}

impl TargetSearchIndex {
    pub(crate) fn upsert(&mut self, id: ThreadId, native_id: Option<String>, state: String, updated_at: String, title: &str) {
        if let Some(&old_slot) = self.by_id.get(&id) {
            self.rows[old_slot as usize] = None;
        }
        let slot = u32::try_from(self.rows.len()).expect("thread count fits u32");
        let mut word_ids = Vec::new();
        for w in words(title) {
            let vid = match self.vocab_map.get(&w) {
                Some(&vid) => vid,
                None => {
                    let vid = u32::try_from(self.vocab.len()).expect("vocab fits u32");
                    self.vocab.push(w.clone());
                    self.vocab_map.insert(w, vid);
                    self.postings.push(Vec::new());
                    vid
                }
            };
            word_ids.push(vid);
        }
        // Add each distinct word in this title to its posting list once.
        for (i, &vid) in word_ids.iter().enumerate() {
            if !word_ids[..i].contains(&vid) {
                self.postings[vid as usize].push(slot);
            }
        }
        self.by_id.insert(id.clone(), slot);
        self.rows.push(Some(IndexedRow {
            id,
            native_id,
            state,
            updated_at,
            word_ids: word_ids.into_boxed_slice(),
        }));
    }

    pub(crate) fn remove(&mut self, id: &ThreadId) {
        if let Some(slot) = self.by_id.remove(id) {
            self.rows[slot as usize] = None;
        }
    }
}

/// Searches one or more [`TargetSearchIndex`]es, returning every match in the exact order of
/// [`rank`] (without loading full summaries).
pub(crate) fn search_indexes(
    indexes: &[(&TargetId, &TargetSearchIndex)],
    params: &FindParams,
) -> (Vec<RankedHit>, bool) {
    let query = params.query.trim();
    if query.is_empty() {
        return (Vec::new(), false);
    }
    let state_filter = params.state.as_ref().map(ThreadState::as_str);

    if looks_like_id(query) {
        let mut exact: Vec<(RankedHit, &str)> = Vec::new();
        let mut prefix: Vec<(RankedHit, &str)> = Vec::new();
        for &(target, index) in indexes {
            if params.target.as_ref().is_some_and(|t| t != target) {
                continue;
            }
            let target_str = target.as_str();
            for row in index.rows.iter().flatten() {
                if state_filter.is_some_and(|st| row.state != st) {
                    continue;
                }
                let id_str = row.id.as_str();
                let native = row.native_id.as_deref().unwrap_or_default();
                let exact_kind = if id_str == query {
                    Some(MatchKind::Id)
                } else if !native.is_empty() && native == query {
                    Some(MatchKind::NativeId)
                } else if address_eq(target_str, id_str, query) {
                    Some(MatchKind::Address)
                } else {
                    None
                };
                if let Some(kind) = exact_kind {
                    exact.push(((target.clone(), row.id.clone(), kind, true, 1.0), row.updated_at.as_str()));
                } else if exact.is_empty() {
                    let prefix_kind = if id_str.starts_with(query) {
                        Some(MatchKind::Id)
                    } else if !native.is_empty() && native.starts_with(query) {
                        Some(MatchKind::NativeId)
                    } else if address_starts_with(target_str, id_str, query) {
                        Some(MatchKind::Address)
                    } else {
                        None
                    };
                    if let Some(kind) = prefix_kind {
                        prefix.push(((target.clone(), row.id.clone(), kind, false, 1.0), row.updated_at.as_str()));
                    }
                }
            }
        }
        let (mut hits, ambiguous) = if exact.is_empty() {
            let n = prefix.len();
            (prefix, n > 1)
        } else {
            let n = exact.len();
            (exact, n > 1)
        };
        if !hits.is_empty() {
            hits.sort_by(|a, b| b.1.cmp(a.1));
            return (hits.into_iter().map(|(h, _)| h).collect(), ambiguous);
        }
    }

    let tq = TitleQuery::new(query);
    if tq.0.is_empty() {
        return (Vec::new(), false);
    }
    let mut hits: Vec<(RankedHit, &str)> = Vec::new();
    for &(target, index) in indexes {
        if params.target.as_ref().is_some_and(|t| t != target) {
            continue;
        }
        // Score each query word against this target's deduplicated vocabulary ONCE.
        let mut qw_matches: Vec<HashMap<u32, f64>> = Vec::with_capacity(tq.0.len());
        let mut seed_idx = 0usize;
        let mut seed_count = usize::MAX;
        let mut any_empty = false;
        for (qi, qw) in tq.0.iter().enumerate() {
            let mut matched = HashMap::new();
            let mut postings_total = 0usize;
            for (vid, w) in index.vocab.iter().enumerate() {
                if qw.is_ascii && w.is_ascii() && w.len() + qw.allowed < qw.text.len() {
                    continue;
                }
                let s = word_score_pre(qw, w);
                if s > 0.0 {
                    let vid_u32 = vid as u32;
                    postings_total += index.postings[vid].len();
                    matched.insert(vid_u32, s);
                }
            }
            if matched.is_empty() {
                any_empty = true;
                break;
            }
            if postings_total < seed_count {
                seed_count = postings_total;
                seed_idx = qi;
            }
            qw_matches.push(matched);
        }
        if any_empty {
            continue;
        }

        // Visit every candidate row from the smallest query-word posting union once.
        let mut seen_slots = std::collections::HashSet::with_capacity(seed_count.min(index.rows.len()));
        let mut stack_used = [false; 64];
        let mut heap_used = Vec::new();
        for &vid in qw_matches[seed_idx].keys() {
            for &slot in &index.postings[vid as usize] {
                if !seen_slots.insert(slot) {
                    continue;
                }
                let Some(row) = index.rows[slot as usize].as_ref() else { continue };
                if state_filter.is_some_and(|st| row.state != st) {
                    continue;
                }
                let wlen = row.word_ids.len();
                if wlen == 0 {
                    continue;
                }
                let used: &mut [bool] = if wlen <= stack_used.len() {
                    stack_used[..wlen].fill(false);
                    &mut stack_used[..wlen]
                } else {
                    heap_used.clear();
                    heap_used.resize(wlen, false);
                    &mut heap_used
                };
                let mut total = 0.0;
                let mut ok = true;
                for matched in &qw_matches {
                    let mut best = (0.0, None);
                    for (i, &wvid) in row.word_ids.iter().enumerate() {
                        let base = matched.get(&wvid).copied().unwrap_or(0.0);
                        let s = base - if used[i] { 0.2 } else { 0.0 };
                        if s > best.0 {
                            best = (s, Some(i));
                        }
                    }
                    let (s, at) = best;
                    if s <= 0.0 {
                        ok = false;
                        break;
                    }
                    if let Some(i) = at {
                        used[i] = true;
                    }
                    total += s;
                }
                if !ok {
                    continue;
                }
                let mut score = total / tq.0.len() as f64;
                if row.word_ids.first().is_some_and(|wvid| qw_matches[0].contains_key(wvid)) {
                    score += 0.02;
                }
                let score = score.min(1.0);
                if score > 0.0 {
                    hits.push(((target.clone(), row.id.clone(), MatchKind::Title, false, score), row.updated_at.as_str()));
                }
            }
        }
    }
    hits.sort_by(|a, b| {
        b.0.4
            .partial_cmp(&a.0.4)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.1.cmp(a.1))
    });
    (hits.into_iter().map(|(h, _)| h).collect(), false)
}

/// Every thread of `threads` (each with its target) that matches `params`, best first.
pub fn rank(threads: &[(TargetId, ThreadSummary)], params: &FindParams) -> Ranked {
    let pool: Vec<&(TargetId, ThreadSummary)> = threads
        .iter()
        .filter(|(target, _)| params.target.as_ref().is_none_or(|t| t == target))
        .filter(|(_, s)| params.state.as_ref().is_none_or(|st| &s.state == st))
        .collect();
    let query = params.query.trim();
    if query.is_empty() {
        return Ranked::default();
    }
    if looks_like_id(query) {
        let mut exact = Vec::new();
        let mut prefix = Vec::new();
        for (target, s) in &pool {
            let address = Address::new(target, &s.id);
            let keys = [
                (MatchKind::Id, s.id.as_str().to_owned()),
                (MatchKind::NativeId, s.native_id.clone().unwrap_or_default()),
                (MatchKind::Address, address.as_str().to_owned()),
            ];
            let found = |full: bool| {
                keys.iter()
                    .find(|(_, k)| !k.is_empty() && if full { k == query } else { k.starts_with(query) })
                    .map(|(kind, _)| *kind)
            };
            let hit = |matched, exact| FoundThread {
                target: target.clone(),
                address: address.clone(),
                matched,
                exact,
                score: 1.0,
                thread: s.clone(),
            };
            if let Some(kind) = found(true) {
                exact.push(hit(kind, true));
            } else if let Some(kind) = found(false) {
                prefix.push(hit(kind, false));
            }
        }
        let (mut hits, ambiguous) = if exact.is_empty() {
            let n = prefix.len();
            (prefix, n > 1)
        } else {
            let n = exact.len();
            (exact, n > 1)
        };
        if !hits.is_empty() {
            hits.sort_by(|a, b| b.thread.updated_at.cmp(&a.thread.updated_at));
            return Ranked { results: hits, ambiguous };
        }
    }
    let title = TitleQuery::new(query);
    let mut hits: Vec<FoundThread> = pool
        .iter()
        .filter_map(|(target, s)| {
            let score = title.score(&s.title);
            (score > 0.0).then(|| FoundThread {
                target: target.clone(),
                address: Address::new(target, &s.id),
                matched: MatchKind::Title,
                exact: false,
                score,
                thread: s.clone(),
            })
        })
        .collect();
    hits.sort_by(|a, b| {
        b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| b.thread.updated_at.cmp(&a.thread.updated_at))
    });
    Ranked { results: hits, ambiguous: false }
}

/// A cursor's error: it is unknown or has expired (answer `invalid_params`).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("this search cursor has expired; search again")]
pub struct CursorExpired;

struct Snapshot {
    /// The matches as of the first page: key, how it matched, its score.
    hits: Vec<(TargetId, ThreadId, MatchKind, bool, f64)>,
    unanswered: Vec<TargetId>,
    ambiguous: bool,
    page: usize,
    created: Instant,
}

/// Pages through search results with cursors (the hub keeps one).
#[derive(Default)]
pub struct Pager {
    snapshots: HashMap<String, Snapshot>,
    next_id: u64,
}

impl std::fmt::Debug for Pager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pager").field("cursors", &self.snapshots.len()).finish()
    }
}

impl Pager {
    /// The rows the page of `params.cursor` shows, if it is still valid at `now`.
    pub(crate) fn cursor_rows(&self, params: &FindParams, now: Instant) -> Vec<(TargetId, ThreadId)> {
        let Some((id, offset)) = params.cursor.as_ref().and_then(|c| c.split_once('.')) else { return Vec::new() };
        let (Ok(offset), Some(snap)) = (offset.parse::<usize>(), self.snapshots.get(id)) else { return Vec::new() };
        if now.duration_since(snap.created) >= CURSOR_TTL {
            return Vec::new();
        }
        let end = (offset + snap.page).min(snap.hits.len());
        snap.hits[offset.min(end)..end].iter().map(|(t, th, ..)| (t.clone(), th.clone())).collect()
    }

    /// One page. Without a cursor, searches `threads` and snapshots the matches; with one,
    /// continues that snapshot, taking each thread's summary as it is now in `threads`.
    pub fn page(&mut self, threads: &[(TargetId, ThreadSummary)], params: &FindParams, now: Instant) -> Result<FindResult, CursorExpired> {
        self.page_with_unanswered(threads, params, now, Vec::new())
    }

    /// One page from pre-ranked hits and only the summaries needed for this page.
    pub(crate) fn page_preranked(
        &mut self,
        hits: Vec<RankedHit>,
        ambiguous: bool,
        summaries: &HashMap<(TargetId, ThreadId), ThreadSummary>,
        params: &FindParams,
        now: Instant,
        unanswered: Vec<TargetId>,
    ) -> Result<FindResult, CursorExpired> {
        self.snapshots.retain(|_, s| now.duration_since(s.created) < CURSOR_TTL);
        let (mut snapshot, offset) = match &params.cursor {
            Some(cursor) => {
                let (id, offset) = cursor.split_once('.').ok_or(CursorExpired)?;
                let offset: usize = offset.parse().map_err(|_| CursorExpired)?;
                let snap = self.snapshots.remove(id).ok_or(CursorExpired)?;
                (snap, offset)
            }
            None => {
                let page = params.limit.map_or(PAGE_MAX, |l| (l as usize).clamp(1, PAGE_MAX));
                (Snapshot { hits, unanswered: Vec::new(), ambiguous, page, created: now }, 0)
            }
        };
        snapshot.unanswered.extend(unanswered);
        snapshot.unanswered.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        snapshot.unanswered.dedup();
        let unanswered = snapshot.unanswered.clone();
        let end = (offset + snapshot.page).min(snapshot.hits.len());
        let results = snapshot.hits[offset.min(end)..end]
            .iter()
            .filter_map(|(target, thread, matched, exact, score)| {
                let summary = summaries.get(&(target.clone(), thread.clone()))?;
                Some(FoundThread {
                    target: target.clone(),
                    address: Address::new(target, thread),
                    matched: *matched,
                    exact: *exact,
                    score: *score,
                    thread: summary.clone(),
                })
            })
            .collect();
        let total = u32::try_from(snapshot.hits.len()).unwrap_or(u32::MAX);
        let ambiguous = snapshot.ambiguous;
        let cursor = (end < snapshot.hits.len()).then(|| {
            let id = params.cursor.as_ref().and_then(|c| c.split_once('.')).map_or_else(
                || {
                    self.next_id += 1;
                    format!("f{}", self.next_id)
                },
                |(id, _)| id.to_owned(),
            );
            if self.snapshots.len() >= MAX_CURSORS
                && let Some(oldest) = self.snapshots.iter().min_by_key(|(_, s)| s.created).map(|(k, _)| k.clone())
            {
                self.snapshots.remove(&oldest);
            }
            self.snapshots.insert(id.clone(), snapshot);
            format!("{id}.{end}")
        });
        Ok(FindResult { results, total, ambiguous, cursor, unanswered })
    }

    pub(crate) fn page_with_unanswered(
        &mut self, threads: &[(TargetId, ThreadSummary)], params: &FindParams, now: Instant, unanswered: Vec<TargetId>,
    ) -> Result<FindResult, CursorExpired> {
        self.snapshots.retain(|_, s| now.duration_since(s.created) < CURSOR_TTL);
        let (mut snapshot, offset) = match &params.cursor {
            Some(cursor) => {
                let (id, offset) = cursor.split_once('.').ok_or(CursorExpired)?;
                let offset: usize = offset.parse().map_err(|_| CursorExpired)?;
                let snap = self.snapshots.remove(id).ok_or(CursorExpired)?;
                (snap, offset)
            }
            None => {
                let ranked = rank(threads, params);
                let page = params.limit.map_or(PAGE_MAX, |l| (l as usize).clamp(1, PAGE_MAX));
                let hits = ranked.results.into_iter().map(|f| (f.target, f.thread.id, f.matched, f.exact, f.score)).collect();
                (Snapshot { hits, unanswered: Vec::new(), ambiguous: ranked.ambiguous, page, created: now }, 0)
            }
        };
        snapshot.unanswered.extend(unanswered);
        snapshot.unanswered.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        snapshot.unanswered.dedup();
        let unanswered = snapshot.unanswered.clone();
        let current: HashMap<(&TargetId, &ThreadId), &ThreadSummary> = threads.iter().map(|(t, s)| ((t, &s.id), s)).collect();
        let end = (offset + snapshot.page).min(snapshot.hits.len());
        let results = snapshot.hits[offset.min(end)..end]
            .iter()
            .filter_map(|(target, thread, matched, exact, score)| {
                let summary = current.get(&(target, thread))?;
                Some(FoundThread {
                    target: target.clone(),
                    address: Address::new(target, thread),
                    matched: *matched,
                    exact: *exact,
                    score: *score,
                    thread: (*summary).clone(),
                })
            })
            .collect();
        let total = u32::try_from(snapshot.hits.len()).unwrap_or(u32::MAX);
        let ambiguous = snapshot.ambiguous;
        let cursor = (end < snapshot.hits.len()).then(|| {
            let id = params.cursor.as_ref().and_then(|c| c.split_once('.')).map_or_else(
                || {
                    self.next_id += 1;
                    format!("f{}", self.next_id)
                },
                |(id, _)| id.to_owned(),
            );
            if self.snapshots.len() >= MAX_CURSORS
                && let Some(oldest) = self.snapshots.iter().min_by_key(|(_, s)| s.created).map(|(k, _)| k.clone())
            {
                self.snapshots.remove(&oldest);
            }
            self.snapshots.insert(id.clone(), snapshot);
            format!("{id}.{end}")
        });
        Ok(FindResult { results, total, ambiguous, cursor, unanswered })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn summary(id: &str, native: Option<&str>, title: &str, updated: &str) -> ThreadSummary {
        let mut v = json!({
            "id": id, "instance": "pi_1", "title": title, "cwd": "/r", "state": "idle", "control": "free",
            "originKind": "hird", "createdAt": "2026-01-01T00:00:00Z", "updatedAt": updated
        });
        if let Some(n) = native {
            v["nativeId"] = json!(n);
        }
        serde_json::from_value(v).unwrap()
    }

    fn fleet() -> Vec<(TargetId, ThreadSummary)> {
        let a = TargetId::new("tg_local");
        let b = TargetId::new("tg_devbox");
        vec![
            (a.clone(), summary("t_aaaa1111", Some("019a-77aa-bb"), "CI integration", "2026-01-05T00:00:00Z")),
            (b.clone(), summary("t_aaaa2222", Some("5f3c9e1d-0000"), "Migrate auth module", "2026-01-04T00:00:00Z")),
            (b, summary("t_bbbb3333", None, "Fix frame decoder", "2026-01-03T00:00:00Z")),
            (a.clone(), summary("t_cccc4444", None, "Explain the handshake", "2026-01-02T00:00:00Z")),
            (a, summary("t_dddd5555", None, "Integration tests for CI", "2026-01-01T00:00:00Z")),
        ]
    }

    fn find(threads: &[(TargetId, ThreadSummary)], params: &FindParams) -> Ranked {
        rank(threads, params)
    }

    fn ids(r: &Ranked) -> Vec<&str> {
        r.results.iter().map(|f| f.thread.id.as_str()).collect()
    }

    #[test]
    fn search_index_matches_rank_for_ids_prefixes_addresses_titles_and_typos() {
        let mut rows = fleet();
        let mut by_target: HashMap<TargetId, TargetSearchIndex> = HashMap::new();
        for (t, s) in &rows {
            by_target.entry(t.clone()).or_default().upsert(
                s.id.clone(),
                s.native_id.clone(),
                s.state.as_str().to_owned(),
                s.updated_at.as_str().to_owned(),
                &s.title,
            );
        }
        // Update one row and verify stale postings are ignored.
        rows[0].1.title = "Renamed CI integration pipeline".into();
        by_target.get_mut(&rows[0].0).unwrap().upsert(
            rows[0].1.id.clone(),
            rows[0].1.native_id.clone(),
            rows[0].1.state.as_str().to_owned(),
            rows[0].1.updated_at.as_str().to_owned(),
            &rows[0].1.title,
        );
        let refs: Vec<(&TargetId, &TargetSearchIndex)> = by_target.iter().collect();
        for q in ["ci integ", "intgration", "handshak", "t_aaaa", "t_aaaa1111", "019a-77aa-bb", "tg_local/t_aaaa1111", "pipeline", "missing_xyz"] {
            let params = FindParams { query: q.into(), ..Default::default() };
            let expected = rank(&rows, &params);
            let (got_hits, got_amb) = search_indexes(&refs, &params);
            assert_eq!(got_amb, expected.ambiguous, "query={q}");
            let exp_tuples: Vec<_> = expected.results.iter().map(|f| (f.target.clone(), f.thread.id.clone(), f.matched, f.exact, f.score.to_bits())).collect();
            let got_tuples: Vec<_> = got_hits.iter().map(|(t, id, m, e, s)| (t.clone(), id.clone(), *m, *e, s.to_bits())).collect();
            assert_eq!(got_tuples, exp_tuples, "query={q}");
        }
    }

    #[test]
    fn scoring_table() {
        // (query, title, matches)
        let table: &[(&str, &str, bool)] = &[
            ("ci integ", "CI integration", true),
            ("integration", "CI integration", true),
            ("intgration", "CI integration", true), // one typo
            ("handshak", "Explain the handshake", true),
            ("frame decodr", "Fix frame decoder", true),
            ("auth", "Migrate auth module", true),
            ("xyz", "Migrate auth module", false),
            ("decoder zebra", "Fix frame decoder", false), // every word must match
            ("ci", "Fix frame decoder", false),
            ("", "anything", false),
        ];
        for (q, t, want) in table {
            assert_eq!(title_score(q, t) > 0.0, *want, "{q:?} vs {t:?}: {}", title_score(q, t));
        }
        // An exact word beats a prefix, a prefix beats a typo.
        assert!(title_score("integration", "CI integration") > title_score("integ", "CI integration"));
        assert!(title_score("integ", "CI integration") > title_score("intgration", "CI integration"));
    }

    #[test]
    fn id_table() {
        let threads = fleet();
        // (query, expected ids in order, ambiguous, matched kind of the first)
        let table: &[(&str, &[&str], bool, Option<MatchKind>)] = &[
            ("t_aaaa1111", &["t_aaaa1111"], false, Some(MatchKind::Id)),
            ("t_aaaa", &["t_aaaa1111", "t_aaaa2222"], true, Some(MatchKind::Id)), // never a guess
            ("t_bbbb", &["t_bbbb3333"], false, Some(MatchKind::Id)),
            ("019a-77aa-bb", &["t_aaaa1111"], false, Some(MatchKind::NativeId)),
            ("5f3c", &["t_aaaa2222"], false, Some(MatchKind::NativeId)),
            ("tg_devbox/t_bbbb3333", &["t_bbbb3333"], false, Some(MatchKind::Address)),
            ("tg_devbox/", &["t_aaaa2222", "t_bbbb3333"], true, Some(MatchKind::Address)),
            ("t_zz99", &[], false, None), // looks like an id, matches nothing, no title either
        ];
        for (q, want, ambiguous, kind) in table {
            let r = find(&threads, &FindParams { query: (*q).into(), ..FindParams::default() });
            assert_eq!(ids(&r), *want, "{q}");
            assert_eq!(r.ambiguous, *ambiguous, "{q}");
            assert_eq!(r.results.first().map(|f| f.matched), *kind, "{q}");
        }
        // Too short to be an id prefix: treated as words.
        assert!(!looks_like_id("t_a"));
        assert!(!looks_like_id("ci integ"));
    }

    #[test]
    fn titles_rank_by_quality_then_recency_and_respect_filters() {
        let threads = fleet();
        let r = find(&threads, &FindParams { query: "ci integ".into(), ..FindParams::default() });
        assert_eq!(ids(&r), ["t_aaaa1111", "t_dddd5555"]);
        assert_eq!(r.results[0].target.as_str(), "tg_local");
        let only_devbox = find(&threads, &FindParams { query: "frame".into(), target: Some(TargetId::new("tg_devbox")), ..FindParams::default() });
        assert_eq!(ids(&only_devbox), ["t_bbbb3333"]);
        let none_here = find(&threads, &FindParams { query: "frame".into(), target: Some(TargetId::new("tg_local")), ..FindParams::default() });
        assert!(none_here.results.is_empty());
        let running = find(&threads, &FindParams { query: "frame".into(), state: Some(ThreadState::Running), ..FindParams::default() });
        assert!(running.results.is_empty());
    }

    /// `word_score` as it was before it was made to avoid allocating, kept to compare.
    fn reference_word_score(q: &str, t: &str) -> f64 {
        fn distance(a: &[char], b: &[char]) -> usize {
            let mut prev: Vec<usize> = (0..=b.len()).collect();
            let mut cur = vec![0; b.len() + 1];
            for (i, ca) in a.iter().enumerate() {
                cur[0] = i + 1;
                for (j, cb) in b.iter().enumerate() {
                    cur[j + 1] = (prev[j] + usize::from(ca != cb)).min(prev[j + 1] + 1).min(cur[j] + 1);
                }
                std::mem::swap(&mut prev, &mut cur);
            }
            prev[b.len()]
        }
        if q == t {
            return 1.0;
        }
        if t.starts_with(q) {
            return 0.8 + 0.15 * (q.chars().count() as f64 / t.chars().count() as f64);
        }
        if q.chars().count() >= 3 && t.contains(q) {
            return 0.7;
        }
        let qc: Vec<char> = q.chars().collect();
        let tc: Vec<char> = t.chars().collect();
        let allowed = match qc.len() { 0..=3 => 0, 4..=6 => 1, _ => 2 };
        if allowed == 0 {
            return 0.0;
        }
        let whole = distance(&qc, &tc);
        let prefix = if tc.len() > qc.len() { distance(&qc, &tc[..qc.len()]) } else { whole };
        let d = whole.min(prefix);
        if d > allowed {
            return 0.0;
        }
        (if d == whole { 0.65 } else { 0.55 }) - 0.1 * (d as f64 - 1.0)
    }

    #[test]
    fn word_scores_are_exactly_the_reference_ones() {
        let (long, longer) = ("a".repeat(68), "a".repeat(70));
        let words = ["integration", "intgration", "integ", "ci", "cı", "frame", "fram", "frmae", "decoder", "decodr", "décodeur",
            "décodr", "handshake", "handshak", "x", "", "auth", "author", "authentication", &longer, &long, "naïve", "naive", "naïv", "ünïcödé", "unicode", "strasse", "straße", "abcdefgh",
            "abcdefhg", "bacdefgh", "abcd", "abdc", "zzzzzzzzzz"];
        for q in words {
            for t in words {
                assert_eq!(word_score(q, t).to_bits(), reference_word_score(q, t).to_bits(), "{q:?} vs {t:?}");
            }
        }
    }

    /// The rows [`Wanted`] keeps, as the hub reads them from the cache.
    fn kept(threads: &[(TargetId, ThreadSummary)], wanted: &Wanted) -> Vec<(TargetId, ThreadSummary)> {
        threads.iter()
            .filter(|(t, s)| wanted.keeps(t, s.id.as_str(), s.native_id.as_deref(), &s.title, s.state.as_str()))
            .cloned()
            .collect()
    }

    #[test]
    fn searching_only_the_wanted_rows_finds_and_pages_exactly_as_searching_all() {
        let words = ["ci", "integration", "frame", "decoder", "auth", "module", "handshake", "tests", "sidebar", "cache"];
        let states = [ThreadState::Idle, ThreadState::Running, ThreadState::Done];
        let targets = [TargetId::new("tg_a"), TargetId::new("tg_b")];
        let mut threads: Vec<(TargetId, ThreadSummary)> = (0..300).map(|i| {
            let title = format!("{} {} {}", words[i % 10], words[(i * 3 + 1) % 10], words[(i * 7 + 2) % 10]);
            let native = (i % 3 == 0).then(|| format!("019a-{i:04}-77"));
            let mut s = summary(&format!("t_{i:04}"), native.as_deref(), &title, &format!("2026-01-{:02}T00:00:00Z", 1 + i % 20));
            s.state = states[i % 3].clone();
            (targets[i % 2].clone(), s)
        }).collect();
        let queries = ["ci integ", "intgration", "frame decodr", "auth", "xyz", "", "  ", "t_00", "t_0042", "019a-0003", "019a",
            "tg_b/t_0001", "tg_b/", "t_zz99", "handshak tests", "cache sidebar ci", "decoder 12"];
        let mut params = Vec::new();
        for q in queries {
            params.push(FindParams { query: q.into(), ..FindParams::default() });
            params.push(FindParams { query: q.into(), target: Some(targets[1].clone()), ..FindParams::default() });
            params.push(FindParams { query: q.into(), state: Some(ThreadState::Running), limit: Some(3), ..FindParams::default() });
        }
        let now = Instant::now();
        for p in &params {
            let (mut all, mut some) = (Pager::default(), Pager::default());
            let wanted = Wanted::new(p, &some, now);
            assert_eq!(rank(&kept(&threads, &wanted), p), rank(&threads, p), "{p:?}");
            let mut a = all.page(&threads, p, now).unwrap();
            let mut b = some.page(&kept(&threads, &wanted), p, now).unwrap();
            assert_eq!(a, b, "{p:?}");
            // Every later page, with a change to the index in between.
            threads[5].1.title = "renamed".into();
            while let Some(cursor) = a.cursor.clone() {
                let next = FindParams { cursor: Some(cursor), ..FindParams::default() };
                let wanted = Wanted::new(&next, &some, now);
                a = all.page(&threads, &next, now).unwrap();
                b = some.page(&kept(&threads, &wanted), &next, now).unwrap();
                assert_eq!(a, b, "{p:?}");
            }
        }
        // An expired cursor reads nothing and is still answered expired.
        let p = FindParams { query: "ci".into(), limit: Some(2), ..FindParams::default() };
        let mut pager = Pager::default();
        let first = pager.page(&threads, &p, now).unwrap();
        let late = now + CURSOR_TTL + Duration::from_secs(1);
        let next = FindParams { cursor: first.cursor, ..FindParams::default() };
        let wanted = Wanted::new(&next, &pager, late);
        assert!(kept(&threads, &wanted).is_empty());
        assert_eq!(pager.page(&[], &next, late), Err(CursorExpired));
    }

    fn page_ids(r: &FindResult) -> Vec<String> {
        r.results.iter().map(|f| f.thread.id.as_str().to_owned()).collect()
    }

    #[test]
    fn three_pages_over_an_index_that_changes_neither_repeat_nor_skip() {
        let tg = TargetId::new("tg");
        let mk = |i: usize| (tg.clone(), summary(&format!("t_{i:04}"), None, "Same title", &format!("2026-01-{:02}T00:00:00Z", 28 - i)));
        let mut index: Vec<_> = (0..25).map(mk).collect();
        let mut pager = Pager::default();
        let now = Instant::now();
        // The page size is capped whatever the caller asks.
        let p1 = pager.page(&index, &FindParams { query: "same".into(), limit: Some(50), ..FindParams::default() }, now).unwrap();
        assert_eq!(p1.results.len(), PAGE_MAX);
        assert_eq!(p1.total, 25);
        // The index changes: a newer matching thread appears (it would rank first), one already
        // shown is renamed so it no longer matches, and one not yet shown is removed.
        index.push((tg.clone(), summary("t_new0", None, "Same title, newest", "2026-02-01T00:00:00Z")));
        index[0].1.title = "Something else".into();
        index.retain(|(_, s)| s.id.as_str() != "t_0012");
        let p2 = pager.page(&index, &FindParams { cursor: p1.cursor.clone(), ..FindParams::default() }, now).unwrap();
        let p3 = pager.page(&index, &FindParams { cursor: p2.cursor.clone(), ..FindParams::default() }, now).unwrap();
        assert!(p3.cursor.is_none());
        let mut seen: Vec<String> = [&p1, &p2, &p3].iter().flat_map(|p| page_ids(p)).collect();
        let n = seen.len();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), n, "no thread repeated");
        let expected: Vec<String> = (0..25).filter(|i| *i != 12).map(|i| format!("t_{i:04}")).collect();
        assert_eq!(seen, expected, "none skipped; the removed one left out; the new one not slipped in");
        assert_eq!(p2.total, 25);
        // A used-up or unknown cursor is expired.
        assert_eq!(pager.page(&index, &FindParams { cursor: Some("f999.10".into()), ..FindParams::default() }, now), Err(CursorExpired));
        // Cursors expire.
        let p1 = pager.page(&index, &FindParams { query: "same".into(), ..FindParams::default() }, now).unwrap();
        let late = now + CURSOR_TTL + Duration::from_secs(1);
        assert_eq!(pager.page(&index, &FindParams { cursor: p1.cursor, ..FindParams::default() }, late), Err(CursorExpired));
    }
}
