//! The host cache: one SQLite file, disposable (docs/05-threads.md#cache--disposable).
//!
//! The hub is its only writer; the window opens it read-only ([`Cache::open_read_only`]).
//!
//! | Table | Contents |
//! | --- | --- |
//! | `targets` | Last known target facts and connection state |
//! | `providers` | One descriptor per instance, with its `revision` |
//! | `threads` | One `ThreadSummary` per thread, indexed newest first per target (`threads_by_update`); `sync_tokens` holds the per-target token |
//! | `thread_positions` | For each cached transcript: the journal position it is valid at, and the thread's live state |
//! | `items` | Cached transcripts, in order |
//! | `projects` | Each target's user-created projects (one JSON list per target) |
//! | `discovery` | Each target's discovery caps (`discovery/caps`) |
//! | `ui_state` | The window's grouping toggles, collapsed groups, last selection |
//!
//! Rules kept here:
//!
//! - **A thread's items and its position commit in one transaction**
//!   ([`Cache::commit_events`], [`Cache::replace_thread`]); a reader sees both or neither.
//! - **A schema-version mismatch drops and rebuilds** the file — there is no migration path.
//! - **Removing a target deletes its rows** ([`Cache::remove_target`]).
//! - **Secret answers are never written** ([`apply::redact_secrets`] runs on every item).
//! - Transcripts are bounded: [`Cache::evict`] drops least-recently-used threads over a cap.

pub mod apply;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use serde_json::Value;
use hird_protocol::attach::ConnectionState;
use hird_protocol::{
    DiscoveryCaps, Epoch, Item, ItemBody, JournalPosition, Project, ProjectId, ProviderDescriptor, Seq, SyncToken, TargetFacts, TargetId, ThreadEvent,
    ThreadEventParams, ThreadId, ThreadState, ThreadSummary,
};

use crate::find::{FindParams, RankedHit, TargetSearchIndex};

pub use apply::LiveState;

/// The cache schema. Any change to the tables bumps it; a file with another number is
/// generally dropped and rebuilt from the targets. V3 is migrated additively to preserve offline projects.
pub const CACHE_SCHEMA: i64 = 4;

const ICON_SCHEMA: &str = r"CREATE TABLE project_icon_variants (
    icon_key TEXT NOT NULL,
    digest TEXT NOT NULL,
    edge INTEGER NOT NULL,
    bytes BLOB NOT NULL,
    last_used INTEGER NOT NULL,
    PRIMARY KEY (icon_key,digest,edge)
);
";

/// The index's order for paged listings ([`Cache::threads_page`], [`Cache::threads`]).
const UPDATE_INDEX: &str = "CREATE INDEX IF NOT EXISTS threads_by_update ON threads (target_id, updated_at DESC, thread_id);";

const SCHEMA: &str = r"
CREATE TABLE targets (
    target_id TEXT PRIMARY KEY,
    facts TEXT,
    state TEXT,
    updated_at INTEGER NOT NULL
);
CREATE TABLE providers (
    target_id TEXT NOT NULL,
    instance_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    descriptor TEXT NOT NULL,
    PRIMARY KEY (target_id, instance_id)
);
CREATE TABLE threads (
    target_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    state TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    summary TEXT NOT NULL,
    PRIMARY KEY (target_id, thread_id)
);
CREATE TABLE sync_tokens (
    target_id TEXT PRIMARY KEY,
    token TEXT NOT NULL
);
CREATE TABLE thread_positions (
    target_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    epoch INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    live TEXT NOT NULL,
    bytes INTEGER NOT NULL DEFAULT 0,
    last_used INTEGER NOT NULL,
    PRIMARY KEY (target_id, thread_id)
);
CREATE TABLE items (
    target_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    ord INTEGER NOT NULL,
    turn_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    item TEXT NOT NULL,
    PRIMARY KEY (target_id, thread_id, item_id)
);
CREATE INDEX items_by_ord ON items (target_id, thread_id, ord);
CREATE TABLE projects (
    target_id TEXT PRIMARY KEY,
    projects TEXT NOT NULL
);
CREATE TABLE discovery (
    target_id TEXT PRIMARY KEY,
    caps TEXT NOT NULL
);
CREATE TABLE ui_state (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";

/// A cache error.
#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    /// SQLite.
    #[error("cache: {0}")]
    Sql(#[from] rusqlite::Error),
    /// A stored value did not decode (the file is rebuilt on the next schema change; the row is
    /// skipped meanwhile).
    #[error("cache: {0}")]
    Json(#[from] serde_json::Error),
    /// Removing a stale file failed.
    #[error("cache: {0}")]
    Io(#[from] std::io::Error),
    /// A fault injected by a test.
    #[error("cache: injected fault")]
    Injected,
    /// An earlier batch is missing from the stored journal.
    #[error("cache: journal batch does not continue the stored position")]
    JournalGap,
}

/// A cached transcript: items in order, the position they are valid at, and live state.
#[derive(Clone, Debug, PartialEq)]
pub struct CachedThread {
    /// Items, oldest first.
    pub items: Vec<Item>,
    /// The journal position the items are valid at.
    pub position: JournalPosition,
    /// Control, running turn, effective capabilities, usage.
    pub live: LiveState,
}

/// A target's last known facts and connection state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedTarget {
    /// From the last `initialize`.
    pub facts: Option<TargetFacts>,
    /// The last state the hub recorded.
    pub state: Option<ConnectionState>,
}

/// Where a test wants a commit to fail (crash-consistency tests).
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Fail after the items are written but before the position is.
    BeforePosition,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PackedPageKey {
    target: TargetId,
    after: Option<(String, String)>,
    max_bytes: usize,
}

/// A pre-packed, pre-serialized page of cached thread summaries for `packedIndex` listings.
#[derive(Debug)]
pub(crate) struct CachedPackedPage {
    /// Pre-serialized compact JSON for the `packed` member (`attach::PackedRows`).
    pub(crate) packed_json: Vec<u8>,
    /// The `(updatedAt, id)` of the last row on this page, if any.
    pub(crate) last: Option<(String, String)>,
    /// Whether more rows follow this page.
    pub(crate) more: bool,
}

/// Cap cached packed pages so memory stays bounded.
const MAX_PACKED_PAGES: usize = 128;

/// The cache. See the module docs.
#[derive(Debug)]
pub struct Cache {
    conn: Connection,
    path: PathBuf,
    fault: Option<Fault>,
    load: Arc<Mutex<CacheLoad>>,
    writable: bool,
    search_index: RefCell<Option<HashMap<TargetId, TargetSearchIndex>>>,
    packed_pages: RefCell<HashMap<PackedPageKey, Arc<CachedPackedPage>>>,
}

#[derive(Debug, Default)]
pub(crate) struct CacheLoad {
    events_commit: crate::load::Histogram,
    wal_checkpoint: crate::load::Histogram,
    delta_writes: DeltaWrites,
}

#[derive(Debug, Default)]
struct DeltaWrites {
    rows: u64,
    item_bytes: u64,
    delta_bytes: u64,
}

impl CacheLoad {
    pub(crate) fn snapshot(&self) -> Value {
        serde_json::json!({
            "eventsCommit": self.events_commit.snapshot(),
            "walCheckpoint": self.wal_checkpoint.snapshot(),
            "itemDeltaRowsRewritten": self.delta_writes.rows,
            "itemDeltaItemBytesRewritten": self.delta_writes.item_bytes,
            "itemDeltaPayloadBytes": self.delta_writes.delta_bytes,
        })
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn to_i64(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn to_u64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

fn remove_db_files(path: &Path) -> std::io::Result<()> {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        match std::fs::remove_file(PathBuf::from(file)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

impl Cache {
    /// Opens (or creates) the cache for writing. A file with another schema version, or one
    /// that cannot be read at all, is deleted and rebuilt empty.
    pub fn open(path: &Path) -> Result<Self, CacheError> {
        match Self::try_open(path) {
            Ok(Some(cache)) => Ok(cache),
            Ok(None) | Err(_) => {
                remove_db_files(path)?;
                Self::try_open(path)?.ok_or(CacheError::Sql(rusqlite::Error::InvalidQuery))
            }
        }
    }

    /// `Ok(None)`: the file has another schema and must be rebuilt.
    fn try_open(path: &Path) -> Result<Option<Self>, CacheError> {
        let conn = Connection::open(path)?;
        crate::paths::make_private_file(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "cache_size", -16_000)?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let tables: i64 = conn.query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table'", [], |r| r.get(0))?;
        if version == 0 && tables == 0 {
            conn.execute_batch(SCHEMA)?;
            conn.execute_batch(ICON_SCHEMA)?;
            conn.pragma_update(None, "user_version", CACHE_SCHEMA)?;
        } else if version == 3 && tables == 9 {
            // Preserve the last known registrations (including offline ones) when
            // introducing the icon library. This migration only adds a cache table.
            conn.execute_batch(&format!("BEGIN IMMEDIATE; {ICON_SCHEMA} PRAGMA user_version={CACHE_SCHEMA}; COMMIT;"))?;
        } else if version != CACHE_SCHEMA {
            return Ok(None);
        }
        // Additive, so not a schema change: a file without it is the same schema (an older
        // hub's), and a reader that does not know it is unaffected.
        conn.execute_batch(UPDATE_INDEX)?;
        // Every write of a thread's events and index rows reuses its statements.
        conn.set_prepared_statement_cache_capacity(64);
        Ok(Some(Self {
            conn,
            path: path.to_owned(),
            fault: None,
            load: Default::default(),
            writable: true,
            search_index: RefCell::new(None),
            packed_pages: RefCell::new(HashMap::new()),
        }))
    }

    /// Opens the cache read-only (the window). Fails if the file is missing or has another
    /// schema — show nothing cached rather than misread it.
    pub fn open_read_only(path: &Path) -> Result<Self, CacheError> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        conn.busy_timeout(std::time::Duration::from_secs(1))?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version != CACHE_SCHEMA {
            return Err(CacheError::Sql(rusqlite::Error::InvalidQuery));
        }
        Ok(Self {
            conn,
            path: path.to_owned(),
            fault: None,
            load: Default::default(),
            writable: false,
            search_index: RefCell::new(None),
            packed_pages: RefCell::new(HashMap::new()),
        })
    }

    /// The file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[doc(hidden)]
    pub fn inject_fault(&mut self, fault: Option<Fault>) {
        self.fault = fault;
    }

    // ── Writes ──────────────────────────────────────────────────────────────────────────

    /// Applies a batch of one thread's journal events and moves its position past the last
    /// one applied, in one transaction. Events whose position is not after the stored one are
    /// skipped, so a repeated batch changes nothing. `position` is used only when the thread
    /// has no stored position and no event applies.
    pub fn commit_events(
        &mut self,
        target: &TargetId,
        thread: &ThreadId,
        events: &[ThreadEventParams],
        position: JournalPosition,
    ) -> Result<(), CacheError> {
        let fault = self.fault;
        let tx = self.conn.transaction()?;
        let stored = read_position(&tx, target, thread)?;
        let (mut live, mut bytes) = match &stored {
            Some((_, live, bytes)) => (live.clone(), *bytes),
            None => (LiveState::default(), 0),
        };
        let mut at = stored.as_ref().map(|(p, _, _)| *p);
        let mut delta_writes = DeltaWrites::default();
        let mut touched = Touched::default();
        for event in events {
            let after = event.position_after();
            if let Some(p) = at {
                if p.epoch != event.epoch {
                    return Err(CacheError::JournalGap);
                }
                if after.seq <= p.seq {
                    continue;
                }
            }
            if event.seq.0 > at.map_or(1, |p| p.seq.0.saturating_add(1)) {
                return Err(CacheError::JournalGap);
            }
            apply_one(&tx, target, thread, &event.event, &mut live, &mut touched, &mut delta_writes)?;
            at = Some(after);
        }
        bytes += touched.store(&tx, target, thread, &mut delta_writes)?;
        if fault == Some(Fault::BeforePosition) {
            return Err(CacheError::Injected); // dropping `tx` rolls everything back
        }
        // The furthest position reached: the last fresh event, else what was stored.
        let position = at.unwrap_or(position);
        write_position(&tx, target, thread, position, &live, bytes)?;
        let started = Instant::now();
        tx.commit()?;
        if let Ok(mut load) = self.load.lock() {
            load.events_commit.record(started.elapsed());
            load.delta_writes.rows += delta_writes.rows;
            load.delta_writes.item_bytes += delta_writes.item_bytes;
            load.delta_writes.delta_bytes += delta_writes.delta_bytes;
        }
        Ok(())
    }

    /// Replaces a thread's cached transcript with a snapshot valid at `position`, in one
    /// transaction (the rebuild after a `reset`).
    pub fn replace_thread(
        &mut self,
        target: &TargetId,
        thread: &ThreadId,
        items_oldest_first: &[Item],
        position: JournalPosition,
        live: &LiveState,
    ) -> Result<(), CacheError> {
        let tx = self.conn.transaction()?;
        tx.prepare_cached("DELETE FROM items WHERE target_id = ?1 AND thread_id = ?2")?.execute(params![target.as_str(), thread.as_str()])?;
        let mut bytes = 0i64;
        for (ord, item) in items_oldest_first.iter().enumerate() {
            let mut item = item.clone();
            apply::redact_secrets(&mut item);
            let json = serde_json::to_string(&item)?;
            bytes += to_i64(json.len() as u64);
            tx.prepare_cached("INSERT OR REPLACE INTO items (target_id, thread_id, item_id, ord, turn_id, kind, item) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)")?.execute(params![target.as_str(), thread.as_str(), item.id.as_str(), to_i64(ord as u64 + 1), item.turn_id.as_str(), item.kind(), json],
            )?;
        }
        write_position(&tx, target, thread, position, live, bytes)?;
        tx.commit()?;
        Ok(())
    }

    /// Updates a thread's live state without moving its position (a new subscription result).
    pub fn set_live(&mut self, target: &TargetId, thread: &ThreadId, live: &LiveState) -> Result<(), CacheError> {
        self.conn.execute(
            "UPDATE thread_positions SET live = ?3 WHERE target_id = ?1 AND thread_id = ?2",
            params![target.as_str(), thread.as_str(), serde_json::to_string(live)?],
        )?;
        Ok(())
    }

    /// Stores the target's facts and connection state.
    pub fn put_target(
        &mut self,
        target: &TargetId,
        facts: Option<&TargetFacts>,
        state: &ConnectionState,
    ) -> Result<(), CacheError> {
        let facts = facts.map(serde_json::to_string).transpose()?;
        self.conn.execute(
            "INSERT INTO targets (target_id, facts, state, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (target_id) DO UPDATE SET facts = COALESCE(excluded.facts, targets.facts), state = excluded.state, updated_at = excluded.updated_at",
            params![target.as_str(), facts, serde_json::to_string(state)?, now_ms()],
        )?;
        Ok(())
    }

    /// Replaces the target's provider descriptors (`provider/list` on connect).
    pub fn replace_providers(&mut self, target: &TargetId, providers: &[ProviderDescriptor]) -> Result<(), CacheError> {
        let tx = self.conn.transaction()?;
        tx.prepare_cached("DELETE FROM providers WHERE target_id = ?1")?.execute(params![target.as_str()])?;
        for p in providers {
            upsert_provider(&tx, target, p)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Stores one descriptor (`provider/updated`), unless a newer revision is already stored.
    pub fn put_provider(&mut self, target: &TargetId, provider: &ProviderDescriptor) -> Result<(), CacheError> {
        let tx = self.conn.transaction()?;
        upsert_provider(&tx, target, provider)?;
        tx.commit()?;
        Ok(())
    }

    /// Applies one `thread/sync` page (or a `thread/updated` / `thread/removed`) and stores the
    /// token, in one transaction. `full` replaces the target's whole index.
    pub fn apply_index(
        &mut self,
        target: &TargetId,
        changed: &[ThreadSummary],
        removed: &[ThreadId],
        token: &SyncToken,
        full_first_page: bool,
    ) -> Result<(), CacheError> {
        let tx = self.conn.transaction()?;
        if full_first_page {
            tx.prepare_cached("DELETE FROM threads WHERE target_id = ?1")?.execute(params![target.as_str()])?;
        }
        if !changed.is_empty() {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO threads (target_id, thread_id, state, updated_at, summary) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for summary in changed {
                stmt.execute(params![
                    target.as_str(),
                    summary.id.as_str(),
                    summary.state.as_str(),
                    summary.updated_at.as_str(),
                    serde_json::to_string(summary)?
                ])?;
            }
        }
        if !removed.is_empty() {
            let mut del_threads = tx.prepare_cached("DELETE FROM threads WHERE target_id = ?1 AND thread_id = ?2")?;
            let mut del_items = tx.prepare_cached("DELETE FROM items WHERE target_id = ?1 AND thread_id = ?2")?;
            let mut del_pos = tx.prepare_cached("DELETE FROM thread_positions WHERE target_id = ?1 AND thread_id = ?2")?;
            for id in removed {
                del_threads.execute(params![target.as_str(), id.as_str()])?;
                del_items.execute(params![target.as_str(), id.as_str()])?;
                del_pos.execute(params![target.as_str(), id.as_str()])?;
            }
        }
        tx.prepare_cached("INSERT OR REPLACE INTO sync_tokens (target_id, token) VALUES (?1, ?2)")?.execute(params![target.as_str(), token.as_str()],
        )?;
        tx.commit()?;
        // Invalidate cached packed pages for this target and update the search index if built.
        if full_first_page || !changed.is_empty() || !removed.is_empty() {
            self.packed_pages.borrow_mut().retain(|k, _| &k.target != target);
            if let Some(indexes) = self.search_index.borrow_mut().as_mut() {
                if full_first_page {
                    indexes.remove(target);
                }
                if !changed.is_empty() || !removed.is_empty() {
                    let idx = indexes.entry(target.clone()).or_default();
                    for summary in changed {
                        idx.upsert(
                            summary.id.clone(),
                            summary.native_id.clone(),
                            summary.state.as_str().to_owned(),
                            summary.updated_at.as_str().to_owned(),
                            &summary.title,
                        );
                    }
                    for id in removed {
                        idx.remove(id);
                    }
                }
            }
        }
        Ok(())
    }

    /// Replaces a target's projects (`project/list` on connect, `project/updated`).
    pub fn replace_projects(&mut self, target: &TargetId, projects: &[Project]) -> Result<(), CacheError> {
        self.conn.execute(
            "INSERT OR REPLACE INTO projects (target_id, projects) VALUES (?1, ?2)",
            params![target.as_str(), serde_json::to_string(projects)?],
        )?;
        Ok(())
    }

    /// Stores a target's discovery caps (`discovery/caps` on connect, `discovery/updated`).
    pub fn put_discovery(&mut self, target: &TargetId, caps: &DiscoveryCaps) -> Result<(), CacheError> {
        self.conn.execute(
            "INSERT OR REPLACE INTO discovery (target_id, caps) VALUES (?1, ?2)",
            params![target.as_str(), serde_json::to_string(caps)?],
        )?;
        Ok(())
    }

    /// A target's discovery caps, as last read from it.
    pub fn discovery(&self, target: &TargetId) -> Result<Option<DiscoveryCaps>, CacheError> {
        let row = self
            .conn
            .query_row("SELECT caps FROM discovery WHERE target_id = ?1", params![target.as_str()], |r| r.get::<_, String>(0))
            .optional()?;
        Ok(row.map(|s| serde_json::from_str(&s)).transpose()?)
    }

    /// Deletes every row of a target.
    pub fn remove_target(&mut self, target: &TargetId) -> Result<(), CacheError> {
        let tx = self.conn.transaction()?;
        for table in ["targets", "providers", "threads", "sync_tokens", "thread_positions", "items", "projects", "discovery"] {
            tx.execute(&format!("DELETE FROM {table} WHERE target_id = ?1"), params![target.as_str()])?;
        }
        tx.commit()?;
        self.packed_pages.borrow_mut().retain(|k, _| &k.target != target);
        if let Some(indexes) = self.search_index.borrow_mut().as_mut() {
            indexes.remove(target);
        }
        Ok(())
    }

    /// "Clear cache": every row of every table (drafts live elsewhere and are not touched).
    pub fn clear(&mut self) -> Result<(), CacheError> {
        let tx = self.conn.transaction()?;
        for table in ["targets", "providers", "threads", "sync_tokens", "thread_positions", "items", "projects", "discovery", "ui_state", "project_icon_variants"] {
            tx.execute(&format!("DELETE FROM {table}"), [])?;
        }
        tx.commit()?;
        self.packed_pages.borrow_mut().clear();
        *self.search_index.borrow_mut() = None;
        Ok(())
    }

    /// Local icon cache scope; never reuse another install's metadata or blobs.
    pub fn project_icon_hub_id(&self)->Result<Option<String>,CacheError>{
        Ok(self.ui_state("projectIconHub")?.and_then(|v|v.as_str().map(str::to_owned)))
    }

    pub(crate) fn set_project_icon_hub_id(&mut self,id:Option<&str>)->Result<(),CacheError>{
        if self.project_icon_hub_id()?.as_deref()!=id {
            self.conn.execute("DELETE FROM project_icon_variants",[])?;
            self.set_ui_state("projectIcons",&Value::Null)?;
        }
        self.set_ui_state("projectIconHub",&serde_json::to_value(id)?)?;
        Ok(())
    }

    /// Disposable manifest snapshot; active operation leases are never served from disk.
    pub fn project_icon_snapshot(&self) -> Result<Option<hird_protocol::attach::HubProjectIconListResult>,CacheError> {
        self.ui_state("projectIcons")?.map(serde_json::from_value).transpose().map_err(Into::into)
    }

    pub(crate) fn replace_project_icon_snapshot(&mut self,mut snapshot:hird_protocol::attach::HubProjectIconListResult)->Result<(),CacheError>{
        snapshot.operations.clear();
        let current: Vec<(String,String,u32)>=snapshot.states.iter().flat_map(|(key,state)| {
            let variants=match state {hird_protocol::attach::ProjectIconState::Set{manifest}=>manifest.variants.as_slice(),_=>&[]};
            variants.iter().filter_map(move |v|v.edge.map(|edge|(key.clone(),v.sha256.clone(),edge)))
        }).collect();
        let existing:Vec<(String,String,u32)>={
            let mut q=self.conn.prepare("SELECT icon_key,digest,edge FROM project_icon_variants")?;
            q.query_map([],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?.collect::<Result<Vec<_>,_>>()?
        };
        for (key,digest,edge) in existing {if !current.contains(&(key.clone(),digest.clone(),edge)){
            self.conn.execute("DELETE FROM project_icon_variants WHERE icon_key=?1 AND digest=?2 AND edge=?3",params![key,digest,edge])?;
        }}
        self.set_ui_state("projectIcons",&serde_json::to_value(snapshot)?)?;
        Ok(())
    }

    /// The digest and the requested edge come from the current authoritative manifest.
    pub fn project_icon_variant(&self, key:&str,digest:&str,edge:u32)->Result<Option<Vec<u8>>,CacheError>{
        self.conn.query_row("SELECT bytes FROM project_icon_variants WHERE icon_key=?1 AND digest=?2 AND edge=?3",
            params![key,digest,edge],|r|r.get(0)).optional().map_err(Into::into)
    }

    pub(crate) fn cache_project_icon_variant(&mut self,key:&str,digest:&str,edge:u32,bytes:&[u8])->Result<(),CacheError>{
        let tx=self.conn.transaction()?;
        tx.execute("INSERT OR REPLACE INTO project_icon_variants VALUES(?1,?2,?3,?4,?5)",params![key,digest,edge,bytes,now_ms()])?;
        while tx.query_row("SELECT COALESCE(SUM(length(bytes)),0) FROM project_icon_variants",[],|r|r.get::<_,u64>(0))?>4*1024*1024 {
            tx.execute("DELETE FROM project_icon_variants WHERE rowid=(SELECT rowid FROM project_icon_variants ORDER BY last_used,rowid LIMIT 1)",[])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Sets (or, with `null`, deletes) a `ui_state` value.
    pub fn set_ui_state(&mut self, key: &str, value: &Value) -> Result<(), CacheError> {
        if value.is_null() {
            self.conn.execute("DELETE FROM ui_state WHERE key = ?1", params![key])?;
        } else {
            self.conn.execute(
                "INSERT OR REPLACE INTO ui_state (key, value) VALUES (?1, ?2)",
                params![key, serde_json::to_string(value)?],
            )?;
        }
        Ok(())
    }

    /// Marks a thread as just used (for least-recently-used eviction).
    pub fn touch(&mut self, target: &TargetId, thread: &ThreadId) -> Result<(), CacheError> {
        self.conn.execute(
            "UPDATE thread_positions SET last_used = ?3 WHERE target_id = ?1 AND thread_id = ?2",
            params![target.as_str(), thread.as_str(), now_ms()],
        )?;
        Ok(())
    }

    /// Evicts least-recently-used transcripts until the cached items total at most
    /// `cap_bytes`, never touching `protected` threads. Returns what was evicted.
    pub fn evict(&mut self, cap_bytes: u64, protected: &[(TargetId, ThreadId)]) -> Result<Vec<(TargetId, ThreadId)>, CacheError> {
        let total: i64 = self.conn.query_row("SELECT COALESCE(SUM(bytes), 0) FROM thread_positions", [], |r| r.get(0))?;
        let mut over = to_u64(total).saturating_sub(cap_bytes);
        if over == 0 {
            return Ok(Vec::new());
        }
        let candidates: Vec<(String, String, i64)> = {
            let mut stmt = self.conn.prepare("SELECT target_id, thread_id, bytes FROM thread_positions ORDER BY last_used ASC")?;
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?
        };
        let tx = self.conn.transaction()?;
        let mut evicted = Vec::new();
        for (target, thread, bytes) in candidates {
            if over == 0 {
                break;
            }
            let key = (TargetId::new(&target), ThreadId::new(&thread));
            if protected.contains(&key) {
                continue;
            }
            tx.prepare_cached("DELETE FROM items WHERE target_id = ?1 AND thread_id = ?2")?.execute(params![target, thread])?;
            tx.prepare_cached("DELETE FROM thread_positions WHERE target_id = ?1 AND thread_id = ?2")?.execute(params![target, thread])?;
            over = over.saturating_sub(to_u64(bytes));
            evicted.push(key);
        }
        tx.commit()?;
        Ok(evicted)
    }

    /// Flushes the write-ahead log into the main file.
    pub fn checkpoint(&mut self) -> Result<(), CacheError> {
        self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }

    /// The store worker owns the only writing connection. A completed WAL checkpoint with
    /// synchronous=NORMAL has synced every transaction that preceded it. PASSIVE leaves long
    /// readers alone and tells us when they prevented a complete checkpoint.
    pub(crate) fn sync_ack_positions(&self) -> Result<bool, CacheError> {
        let mode: String = self.conn.pragma_query_value(Some(rusqlite::DatabaseName::Main), "journal_mode", |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Ok(false);
        }
        let started = Instant::now();
        let (busy, log, checkpointed): (i64, i64, i64) = self.conn.query_row(
            "PRAGMA main.wal_checkpoint(PASSIVE)", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        )?;
        if let Ok(mut load) = self.load.lock() { load.wal_checkpoint.record(started.elapsed()); }
        Ok(busy == 0 && log >= 0 && log == checkpointed)
    }

    pub(crate) fn load_metrics(&self) -> Arc<Mutex<CacheLoad>> {
        self.load.clone()
    }

    pub(crate) fn holds_position(&self, target: &TargetId, thread: &ThreadId, position: JournalPosition) -> Result<bool, CacheError> {
        Ok(self.conn.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM thread_positions WHERE target_id = ?1 AND thread_id = ?2 AND epoch = ?3 AND seq >= ?4)"
        )?.query_row(
            params![target.as_str(), thread.as_str(), to_i64(position.epoch.0), to_i64(position.seq.0)],
            |row| row.get(0),
        )?)
    }

    /// A consistent copy of the store into `dest`, for moving the hub (docs/15-hub-transfer.md).
    pub(crate) fn snapshot_into(&self, dest: &std::path::Path) -> Result<(), String> {
        crate::transfer::vacuum_into(&self.conn, dest)
    }

    // ── Reads (the window uses these on a read-only handle) ─────────────────────────────

    /// A cached transcript, items and position read in one transaction.
    pub fn thread(&mut self, target: &TargetId, thread: &ThreadId) -> Result<Option<CachedThread>, CacheError> {
        let tx = self.conn.transaction()?;
        let Some((position, live, _)) = read_position(&tx, target, thread)? else {
            return Ok(None);
        };
        let items = {
            let mut stmt = tx.prepare("SELECT item FROM items WHERE target_id = ?1 AND thread_id = ?2 ORDER BY ord ASC")?;
            let rows = stmt.query_map(params![target.as_str(), thread.as_str()], |r| r.get::<_, String>(0))?;
            let mut items = Vec::new();
            for row in rows {
                items.push(serde_json::from_str::<Item>(&row?)?);
            }
            items
        };
        tx.commit()?;
        Ok(Some(CachedThread { items, position, live }))
    }

    /// Every stored position (the hub loads these at start).
    pub fn positions(&self) -> Result<Vec<(TargetId, ThreadId, JournalPosition)>, CacheError> {
        let mut stmt = self.conn.prepare("SELECT target_id, thread_id, epoch, seq FROM thread_positions")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                TargetId::new(r.get::<_, String>(0)?),
                ThreadId::new(r.get::<_, String>(1)?),
                JournalPosition { epoch: Epoch(to_u64(r.get(2)?)), seq: Seq(to_u64(r.get(3)?)) },
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The target's sync token.
    pub fn sync_token(&self, target: &TargetId) -> Result<Option<SyncToken>, CacheError> {
        Ok(self
            .conn
            .query_row("SELECT token FROM sync_tokens WHERE target_id = ?1", params![target.as_str()], |r| r.get::<_, String>(0))
            .optional()?
            .map(SyncToken::new))
    }

    /// Every target's sync token.
    pub fn sync_tokens(&self) -> Result<Vec<(TargetId, SyncToken)>, CacheError> {
        let mut stmt = self.conn.prepare("SELECT target_id, token FROM sync_tokens")?;
        let rows = stmt.query_map([], |r| Ok((TargetId::new(r.get::<_, String>(0)?), SyncToken::new(r.get::<_, String>(1)?))))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The target's cached thread index.
    pub fn threads(&self, target: &TargetId) -> Result<Vec<ThreadSummary>, CacheError> {
        let mut stmt = self.conn.prepare("SELECT summary FROM threads WHERE target_id = ?1 ORDER BY updated_at DESC")?;
        let rows = stmt.query_map(params![target.as_str()], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    /// One page of the target's cached index, newest first (`updatedAt` descending, then id),
    /// starting after the row `after` names (`(updatedAt, id)`, which need not exist any more):
    /// rows until their serialized summaries would pass `max_bytes` (at least one), and
    /// whether rows remain. Reads only the page's rows, in the order of `threads_by_update`.
    pub fn threads_page(
        &self,
        target: &TargetId,
        after: Option<(&str, &str)>,
        max_bytes: usize,
    ) -> Result<(Vec<ThreadSummary>, bool), CacheError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT summary FROM threads INDEXED BY threads_by_update WHERE target_id = ?1
             AND (?2 IS NULL OR updated_at < ?2 OR (updated_at = ?2 AND thread_id > ?3))
             ORDER BY updated_at DESC, thread_id ASC",
        )?;
        let (updated, id) = after.unzip();
        let mut rows = stmt.query(params![target.as_str(), updated, id])?;
        let mut out = Vec::new();
        let mut bytes = 0;
        while let Some(row) = rows.next()? {
            let raw = row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
            let size = raw.len();
            if !out.is_empty() && bytes + size > max_bytes {
                return Ok((out, true));
            }
            let summary: ThreadSummary = serde_json::from_str(raw)?;
            bytes += size;
            out.push(summary);
        }
        Ok((out, false))
    }

    /// One pre-packed page of a target's cached index, avoiding intermediate `ThreadSummary`
    /// decode/re-encode and caching the serialized `PackedRows` bytes across windows until the
    /// target's index changes.
    pub(crate) fn packed_page(
        &self,
        target: &TargetId,
        after: Option<(&str, &str)>,
        max_bytes: usize,
    ) -> Result<Arc<CachedPackedPage>, CacheError> {
        let key = PackedPageKey {
            target: target.clone(),
            after: after.map(|(u, i)| (u.to_owned(), i.to_owned())),
            max_bytes,
        };
        if self.writable
            && let Some(hit) = self.packed_pages.borrow().get(&key)
        {
            return Ok(hit.clone());
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT updated_at, thread_id, summary FROM threads INDEXED BY threads_by_update WHERE target_id = ?1
             AND (?2 IS NULL OR updated_at < ?2 OR (updated_at = ?2 AND thread_id > ?3))
             ORDER BY updated_at DESC, thread_id ASC",
        )?;
        let (updated, id) = after.unzip();
        let mut rows = stmt.query(params![target.as_str(), updated, id])?;
        let mut raws = Vec::new();
        let mut last: Option<(String, String)> = None;
        let mut bytes = 0usize;
        let mut more = false;
        while let Some(row) = rows.next()? {
            let raw = row.get_ref(2)?.as_str().map_err(rusqlite::Error::from)?;
            let size = raw.len();
            if !raws.is_empty() && bytes + size > max_bytes {
                more = true;
                break;
            }
            bytes += size;
            let u = row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
            let tid = row.get_ref(1)?.as_str().map_err(rusqlite::Error::from)?;
            last = Some((u.to_owned(), tid.to_owned()));
            raws.push(raw.to_owned());
        }
        let packed = hird_protocol::attach::pack_raw_rows(&raws);
        let packed_json = serde_json::to_vec(&packed)?;
        let page = Arc::new(CachedPackedPage { packed_json, last, more });
        if self.writable {
            let mut cache = self.packed_pages.borrow_mut();
            if cache.len() >= MAX_PACKED_PAGES {
                cache.clear();
            }
            cache.insert(key, page.clone());
        }
        Ok(page)
    }

    /// Ensures the in-memory search index is loaded from SQLite (for writable hub caches).
    fn ensure_search_index(&self) -> Result<(), CacheError> {
        if self.search_index.borrow().is_some() {
            return Ok(());
        }
        #[derive(serde::Deserialize)]
        struct Lite<'a> {
            #[serde(borrow, default, rename = "nativeId")]
            native_id: Option<std::borrow::Cow<'a, str>>,
            #[serde(borrow, default)]
            title: std::borrow::Cow<'a, str>,
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT target_id, thread_id, state, updated_at, summary FROM threads ORDER BY updated_at DESC",
        )?;
        let mut rows = stmt.query([])?;
        let mut indexes: HashMap<TargetId, TargetSearchIndex> = HashMap::new();
        while let Some(row) = rows.next()? {
            let text = |i| row.get_ref(i).and_then(|v| v.as_str().map_err(rusqlite::Error::from));
            let target = TargetId::new(text(0)?);
            let thread_id = ThreadId::new(text(1)?);
            let state = text(2)?.to_owned();
            let updated_at = text(3)?.to_owned();
            let lite: Lite<'_> = serde_json::from_str(text(4)?)?;
            indexes.entry(target).or_default().upsert(
                thread_id,
                lite.native_id.map(std::borrow::Cow::into_owned),
                state,
                updated_at,
                &lite.title,
            );
        }
        *self.search_index.borrow_mut() = Some(indexes);
        Ok(())
    }

    /// Searches `targets` using the in-memory inverted index and hydrates full `ThreadSummary`
    /// rows from SQLite ONLY for the page to return.
    pub(crate) fn search_threads(
        &self,
        targets: &[TargetId],
        params: &FindParams,
        cursor_rows: Option<&[(TargetId, ThreadId)]>,
        only: Option<&std::collections::HashSet<(TargetId, ThreadId)>>,
    ) -> Result<(Vec<RankedHit>, bool, HashMap<(TargetId, ThreadId), ThreadSummary>), CacheError> {
        if let Some(keys) = cursor_rows {
            let mut summaries = HashMap::with_capacity(keys.len());
            let mut stmt = self.conn.prepare_cached(
                "SELECT summary FROM threads WHERE target_id = ?1 AND thread_id = ?2",
            )?;
            for (target, thread) in keys {
                if let Some(raw) = stmt
                    .query_row(params![target.as_str(), thread.as_str()], |r| r.get::<_, String>(0))
                    .optional()?
                {
                    summaries.insert((target.clone(), thread.clone()), serde_json::from_str(&raw)?);
                }
            }
            return Ok((Vec::new(), false, summaries));
        }
        self.ensure_search_index()?;
        let guard = self.search_index.borrow();
        let indexes = guard.as_ref().expect("search index populated");
        let refs: Vec<(&TargetId, &TargetSearchIndex)> = targets
            .iter()
            .filter_map(|t| indexes.get(t).map(|idx| (t, idx)))
            .collect();
        let (mut hits, ambiguous) = crate::find::search_indexes(&refs, params);
        drop(guard);
        // A `project` filter keeps only that project's threads, before the page is taken.
        if let Some(only) = only {
            hits.retain(|(t, th, ..)| only.contains(&(t.clone(), th.clone())));
        }
        let page_size = params.limit.map_or(crate::find::PAGE_MAX, |l| (l as usize).clamp(1, crate::find::PAGE_MAX));
        let mut summaries = HashMap::with_capacity(page_size.min(hits.len()));
        if !hits.is_empty() {
            let mut stmt = self.conn.prepare_cached(
                "SELECT summary FROM threads WHERE target_id = ?1 AND thread_id = ?2",
            )?;
            for (target, thread, ..) in hits.iter().take(page_size) {
                if let Some(raw) = stmt
                    .query_row(params![target.as_str(), thread.as_str()], |r| r.get::<_, String>(0))
                    .optional()?
                {
                    summaries.insert((target.clone(), thread.clone()), serde_json::from_str(&raw)?);
                }
            }
        }
        Ok((hits, ambiguous, summaries))
    }

    /// The target's cached threads in one registered project (cross-machine-projects); only
    /// those rows are decoded.
    pub(crate) fn threads_of_project(&self, target: &TargetId, project: &ProjectId) -> Result<Vec<ThreadSummary>, CacheError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT summary FROM threads WHERE target_id = ?1 AND json_extract(summary, '$.project.id') = ?2",
        )?;
        let rows = stmt.query_map(params![target.as_str(), project.as_str()], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    /// The ids of the target's cached threads in one registered project.
    pub(crate) fn thread_ids_of_project(&self, target: &TargetId, project: &ProjectId) -> Result<Vec<ThreadId>, CacheError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT thread_id FROM threads WHERE target_id = ?1 AND json_extract(summary, '$.project.id') = ?2",
        )?;
        let rows = stmt.query_map(params![target.as_str(), project.as_str()], |r| r.get::<_, String>(0))?;
        Ok(rows.map(|r| r.map(ThreadId::new)).collect::<Result<_, _>>()?)
    }

    /// Count of cached threads per state for one target (avoids decoding full summaries).
    pub(crate) fn thread_state_counts(&self, target: &TargetId) -> Result<Vec<(ThreadState, usize)>, CacheError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT state, COUNT(*) FROM threads WHERE target_id = ?1 GROUP BY state",
        )?;
        let rows = stmt.query_map(params![target.as_str()], |r| {
            Ok((ThreadState::from_wire(&r.get::<_, String>(0)?), usize::try_from(r.get::<_, i64>(1)?).unwrap_or(0)))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The target's cached summaries that `keep` wants, in [`Cache::threads`]'s order. `keep`
    /// is given each row's id, conversation id, title and state, read without decoding the
    /// rest; only the rows it keeps are decoded whole (a search over thousands of threads).
    pub fn threads_where(
        &self,
        target: &TargetId,
        mut keep: impl FnMut(&str, Option<&str>, &str, &str) -> bool,
    ) -> Result<Vec<ThreadSummary>, CacheError> {
        #[derive(serde::Deserialize)]
        struct Row<'a> {
            #[serde(borrow, default, rename = "nativeId")]
            native_id: Option<std::borrow::Cow<'a, str>>,
            #[serde(borrow, default)]
            title: std::borrow::Cow<'a, str>,
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT thread_id, state, summary FROM threads WHERE target_id = ?1 ORDER BY updated_at DESC",
        )?;
        let mut rows = stmt.query(params![target.as_str()])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let text = |i| row.get_ref(i).and_then(|v| v.as_str().map_err(rusqlite::Error::from));
            let summary = text(2)?;
            let lite: Row<'_> = serde_json::from_str(summary)?;
            if keep(text(0)?, lite.native_id.as_deref(), &lite.title, text(1)?) {
                out.push(serde_json::from_str(summary)?);
            }
        }
        Ok(out)
    }

    /// Next eligible checkout in a stable round-robin order. Only read a single id;
    /// do not load every cached conversation on the periodic PR polling path.
    pub(crate) fn settle_candidate(&self, target: &TargetId, after: Option<&ThreadId>) -> Result<Option<ThreadId>, CacheError> {
        let mut stmt = self.conn.prepare(
            "SELECT thread_id FROM threads WHERE target_id=?1 AND (?2 IS NULL OR thread_id>?2)
             AND COALESCE(json_extract(summary,'$.archived'),0)=0
             AND json_extract(summary,'$.unavailable') IS NULL
             AND COALESCE(json_extract(summary,'$.git.removed'),0)=0
             AND json_extract(summary,'$.git.branch') IS NOT NULL
             ORDER BY thread_id LIMIT 1")?;
        let next = stmt.query_row(params![target.as_str(), after.map(ThreadId::as_str)],
            |row| row.get::<_, String>(0)).optional()?;
        let next = if next.is_none() && after.is_some() {
            stmt.query_row(params![target.as_str(), Option::<&str>::None], |row| row.get::<_, String>(0)).optional()?
        } else { next };
        Ok(next.map(ThreadId::new))
    }

    /// One summary from the cached index.
    pub fn thread_summary(&self, target: &TargetId, thread: &ThreadId) -> Result<Option<ThreadSummary>, CacheError> {
        let summary = self.conn.query_row(
            "SELECT summary FROM threads WHERE target_id = ?1 AND thread_id = ?2",
            params![target.as_str(), thread.as_str()],
            |row| row.get::<_, String>(0),
        ).optional()?;
        Ok(summary.as_deref().map(serde_json::from_str).transpose()?)
    }

    /// Every thread's last known state and parent, for hub lifecycle and browser routing.
    pub fn thread_states(&self) -> Result<Vec<(TargetId, ThreadId, ThreadState, Option<hird_protocol::Address>)>, CacheError> {
        let mut stmt = self.conn.prepare("SELECT target_id, thread_id, state, json_extract(summary, '$.spawnedBy') FROM threads")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                TargetId::new(r.get::<_, String>(0)?),
                ThreadId::new(r.get::<_, String>(1)?),
                ThreadState::from_wire(&r.get::<_, String>(2)?),
                r.get::<_, Option<String>>(3)?.map(hird_protocol::Address),
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The target's cached projects.
    pub fn projects(&self, target: &TargetId) -> Result<Vec<Project>, CacheError> {
        let text = self
            .conn
            .query_row("SELECT projects FROM projects WHERE target_id = ?1", params![target.as_str()], |r| r.get::<_, String>(0))
            .optional()?;
        Ok(text.map(|t| serde_json::from_str(&t)).transpose()?.unwrap_or_default())
    }

    /// The target's cached provider descriptors.
    pub fn providers(&self, target: &TargetId) -> Result<Vec<ProviderDescriptor>, CacheError> {
        let mut stmt = self.conn.prepare("SELECT descriptor FROM providers WHERE target_id = ?1 ORDER BY instance_id")?;
        let rows = stmt.query_map(params![target.as_str()], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    /// The target's last known facts and state.
    pub fn target(&self, target: &TargetId) -> Result<Option<CachedTarget>, CacheError> {
        let row = self
            .conn
            .query_row("SELECT facts, state FROM targets WHERE target_id = ?1", params![target.as_str()], |r| {
                Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?))
            })
            .optional()?;
        let Some((facts, state)) = row else { return Ok(None) };
        let facts = facts.map(|f| serde_json::from_str(&f)).transpose()?;
        let state = state.map(|s| serde_json::from_str(&s)).transpose()?;
        Ok(Some(CachedTarget { facts, state }))
    }

    /// A `ui_state` value.
    pub fn ui_state(&self, key: &str) -> Result<Option<Value>, CacheError> {
        let text = self
            .conn
            .query_row("SELECT value FROM ui_state WHERE key = ?1", params![key], |r| r.get::<_, String>(0))
            .optional()?;
        Ok(text.map(|t| serde_json::from_str(&t)).transpose()?)
    }

    /// Number of rows a target has across the cache (tests, diagnostics).
    pub fn target_row_count(&self, target: &TargetId) -> Result<u64, CacheError> {
        let mut total = 0;
        for table in ["targets", "providers", "threads", "sync_tokens", "thread_positions", "items", "projects", "discovery"] {
            let n: i64 =
                self.conn.query_row(&format!("SELECT count(*) FROM {table} WHERE target_id = ?1"), params![target.as_str()], |r| {
                    r.get(0)
                })?;
            total += to_u64(n);
        }
        Ok(total)
    }
}

fn upsert_provider(tx: &Transaction<'_>, target: &TargetId, p: &ProviderDescriptor) -> Result<(), CacheError> {
    tx.prepare_cached("INSERT INTO providers (target_id, instance_id, revision, descriptor) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (target_id, instance_id) DO UPDATE SET revision = excluded.revision, descriptor = excluded.descriptor
         WHERE excluded.revision >= providers.revision")?.execute(params![target.as_str(), p.instance.as_str(), to_i64(p.revision), serde_json::to_string(p)?],
    )?;
    Ok(())
}

fn read_position(
    tx: &Transaction<'_>,
    target: &TargetId,
    thread: &ThreadId,
) -> Result<Option<(JournalPosition, LiveState, i64)>, CacheError> {
    let row = tx
        .prepare_cached("SELECT epoch, seq, live, bytes FROM thread_positions WHERE target_id = ?1 AND thread_id = ?2")?.query_row(params![target.as_str(), thread.as_str()],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?)),
        )
        .optional()?;
    let Some((epoch, seq, live, bytes)) = row else { return Ok(None) };
    let live = serde_json::from_str(&live).unwrap_or_default();
    Ok(Some((JournalPosition { epoch: Epoch(to_u64(epoch)), seq: Seq(to_u64(seq)) }, live, bytes)))
}

fn write_position(
    tx: &Transaction<'_>,
    target: &TargetId,
    thread: &ThreadId,
    position: JournalPosition,
    live: &LiveState,
    bytes: i64,
) -> Result<(), CacheError> {
    tx.prepare_cached("INSERT OR REPLACE INTO thread_positions (target_id, thread_id, epoch, seq, live, bytes, last_used) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)")?.execute(params![
            target.as_str(),
            thread.as_str(),
            to_i64(position.epoch.0),
            to_i64(position.seq.0),
            serde_json::to_string(live)?,
            bytes.max(0),
            now_ms()
        ],
    )?;
    Ok(())
}

fn load_item(tx: &Transaction<'_>, target: &TargetId, thread: &ThreadId, item: &str) -> Result<Option<Item>, CacheError> {
    let text = tx
        .prepare_cached("SELECT item FROM items WHERE target_id = ?1 AND thread_id = ?2 AND item_id = ?3")?.query_row(params![target.as_str(), thread.as_str(), item],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    Ok(text.map(|t| serde_json::from_str(&t)).transpose()?)
}

/// Writes an item in place and returns the storage size change and serialized bytes written.
fn store_item(tx: &Transaction<'_>, target: &TargetId, thread: &ThreadId, item: &Item) -> Result<(i64, u64), CacheError> {
    let mut item = item.clone();
    apply::redact_secrets(&mut item);
    let json = serde_json::to_string(&item)?;
    let existing: Option<(i64, i64)> = tx
        .prepare_cached("SELECT ord, length(item) FROM items WHERE target_id = ?1 AND thread_id = ?2 AND item_id = ?3")?.query_row(params![target.as_str(), thread.as_str(), item.id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (ord, old_len) = match existing {
        Some(found) => found,
        None => {
            let max: i64 = tx.prepare_cached("SELECT COALESCE(MAX(ord), 0) FROM items WHERE target_id = ?1 AND thread_id = ?2")?.query_row(params![target.as_str(), thread.as_str()],
                |r| r.get(0),
            )?;
            (max + 1, 0)
        }
    };
    tx.prepare_cached("INSERT OR REPLACE INTO items (target_id, thread_id, item_id, ord, turn_id, kind, item) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)")?.execute(params![target.as_str(), thread.as_str(), item.id.as_str(), ord, item.turn_id.as_str(), item.kind(), json],
    )?;
    Ok((to_i64(json.len() as u64) - old_len, json.len() as u64))
}

/// The items a batch of events changed, held until the batch ends and then written once each
/// (a streamed message's thousands of deltas would otherwise rewrite the whole item each time,
/// quadratic in its length). Each is held as it is stored — secrets redacted — so a later event
/// of the batch sees what it would have read back.
#[derive(Default)]
struct Touched {
    /// In the order first changed, which is the order new items are numbered in.
    items: Vec<(Item, bool)>,
    at: std::collections::HashMap<String, usize>,
}

impl Touched {
    /// The item as it stands in this batch: held, or read from the cache.
    fn get(&mut self, tx: &Transaction<'_>, target: &TargetId, thread: &ThreadId, id: &str) -> Result<Option<Item>, CacheError> {
        match self.at.get(id) {
            Some(&i) => Ok(Some(self.items[i].0.clone())),
            None => load_item(tx, target, thread, id),
        }
    }

    /// Replaces the item; `delta`: changed by a delta (for the load counters).
    fn put(&mut self, mut item: Item, delta: bool) {
        apply::redact_secrets(&mut item);
        match self.at.get(item.id.as_str()) {
            Some(&i) => {
                let entry = &mut self.items[i];
                entry.1 |= delta;
                entry.0 = item;
            }
            None => {
                self.at.insert(item.id.as_str().to_owned(), self.items.len());
                self.items.push((item, delta));
            }
        }
    }

    /// Whether `id` is held (a delta then changes it in place, without a copy).
    fn held_mut(&mut self, id: &str) -> Option<&mut (Item, bool)> {
        self.at.get(id).map(|&i| &mut self.items[i])
    }

    /// Writes every held item; the storage size change.
    fn store(self, tx: &Transaction<'_>, target: &TargetId, thread: &ThreadId, delta_writes: &mut DeltaWrites) -> Result<i64, CacheError> {
        let mut bytes = 0;
        for (item, delta) in self.items {
            let (size_change, written) = store_item(tx, target, thread, &item)?;
            bytes += size_change;
            if delta {
                delta_writes.rows += 1;
                delta_writes.item_bytes += written;
            }
        }
        Ok(bytes)
    }
}

fn apply_one(
    tx: &Transaction<'_>,
    target: &TargetId,
    thread: &ThreadId,
    event: &ThreadEvent,
    live: &mut LiveState,
    touched: &mut Touched,
    delta_writes: &mut DeltaWrites,
) -> Result<(), CacheError> {
    match event {
        ThreadEvent::ItemStarted(e) | ThreadEvent::ItemCompleted(e) => touched.put(e.item.clone(), false),
        ThreadEvent::ItemUpdated(e) => touched.put(e.item.clone(), false),
        ThreadEvent::ItemDelta(e) => {
            let applied = match touched.held_mut(e.item_id.as_str()) {
                Some((item, delta)) => {
                    let applied = apply::apply_delta(item, &e.field, &e.delta);
                    *delta |= applied;
                    applied
                }
                None => match load_item(tx, target, thread, e.item_id.as_str())? {
                    Some(mut item) => {
                        let applied = apply::apply_delta(&mut item, &e.field, &e.delta);
                        if applied {
                            touched.put(item, true);
                        }
                        applied
                    }
                    None => false,
                },
            };
            if applied {
                delta_writes.delta_bytes += e.delta.len() as u64;
            }
        }
        ThreadEvent::RequestChanged(e) => {
            if let Some(mut item) = touched.get(tx, target, thread, e.item_id.as_str())?
                && let ItemBody::Request(request) = &mut item.body
            {
                request.state = e.state.clone();
                if e.dismissible.is_some() {
                    request.dismissible = e.dismissible;
                } else if e.state != hird_protocol::RequestState::Pending {
                    request.dismissible = None;
                }
                if e.dismiss_stops_turn.is_some() || e.state != hird_protocol::RequestState::Pending {
                    request.dismiss_stops_turn = e.dismiss_stops_turn;
                }
                if matches!(e.state, hird_protocol::RequestState::Resolved | hird_protocol::RequestState::Expired | hird_protocol::RequestState::Dismissed) {
                    item.status = hird_protocol::ItemStatus::Completed;
                }
                if e.resolution.is_some() {
                    request.resolution = e.resolution.clone();
                }
                touched.put(item, false);
            }
        }
        ThreadEvent::TurnStarted(e) => live.active_turn = Some(e.turn_id.clone()),
        ThreadEvent::TurnCompleted(e) => {
            if live.active_turn.as_ref() == Some(&e.turn_id) {
                live.active_turn = None;
            }
            live.last_turn = Some((e.turn_id.clone(), e.status.clone()));
        }
        ThreadEvent::ControlChanged(e) => {
            live.control = Some(e.control.clone());
            live.control_holder = e.holder.clone();
            live.active_turn = e.active_turn.clone();
        }
        ThreadEvent::SettingsChanged(e) => live.effective = Some(e.effective.clone()),
        ThreadEvent::UsageUpdated(e) => {
            if e.tokens.is_some() {
                live.tokens = e.tokens.clone();
            }
            if e.context.is_some() {
                live.context = e.context.clone();
            }
        }
        ThreadEvent::QueueChanged(e) => apply::apply_queue(&mut live.queued, e),
        ThreadEvent::HoldChanged(e) => live.hold = e.hold.clone(),
        ThreadEvent::Unknown(_) => {}
    }
    Ok(())
}

#[cfg(test)]
mod ack_checkpoint_tests {
    use super::*;

    #[test]
    fn a_reader_pinning_the_wal_prevents_verification_of_later_positions() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cache.sqlite");
        let mut cache = Cache::open(&db).unwrap();
        let target = TargetId::new("target");
        let thread = ThreadId::new("thread");
        let first = JournalPosition { epoch: hird_protocol::Epoch(1), seq: hird_protocol::Seq(1) };
        let second = JournalPosition { seq: hird_protocol::Seq(2), ..first };

        cache.commit_events(&target, &thread, &[], first).unwrap();
        assert!(cache.sync_ack_positions().unwrap());
        let reader = Cache::open_read_only(&db).unwrap();
        reader.conn.execute_batch("BEGIN; SELECT count(*) FROM thread_positions;").unwrap();
        cache.replace_thread(&target, &thread, &[], second, &LiveState::default()).unwrap();
        assert!(cache.holds_position(&target, &thread, second).unwrap());
        assert!(!cache.sync_ack_positions().unwrap(), "a visible row is not a verified durable position");
        reader.conn.execute_batch("ROLLBACK").unwrap();
        assert!(cache.sync_ack_positions().unwrap());
        assert!(cache.holds_position(&target, &thread, second).unwrap());
    }
}

#[cfg(test)]
mod batch_tests {
    use super::*;
    use serde_json::json;

    fn event(seq: u64, event: serde_json::Value) -> ThreadEventParams {
        serde_json::from_value(json!({ "threadId": "th", "epoch": 1, "seq": seq, "event": event })).unwrap()
    }

    /// A turn with a secret question answered, two streamed messages, a tool's output, and
    /// deltas that do not apply.
    fn turn() -> Vec<ThreadEventParams> {
        let msg = |id: &str, text: &str, status: &str| json!({ "type": "itemStarted", "item": {
            "id": id, "turnId": "u1", "status": status, "kind": "agentMessage", "text": text } });
        let delta = |id: &str, field: &str, d: String| json!({ "type": "itemDelta", "itemId": id, "field": field, "delta": d });
        let mut events = vec![
            json!({ "type": "turnStarted", "turnId": "u1", "origin": "user" }),
            json!({ "type": "itemStarted", "item": { "id": "request:q1", "turnId": "u1", "status": "inProgress", "kind": "request",
                "requestId": "q1", "requestKind": "question", "state": "pending", "blocking": true,
                "questions": [{ "id": "pw", "text": "Password?", "secret": true }, { "id": "name", "text": "Name?" }] } }),
            msg("m1", "", "inProgress"),
        ];
        for i in 0..40 {
            events.push(delta("m1", "text", format!("w{i} ")));
            if i == 10 {
                events.push(json!({ "type": "requestChanged", "itemId": "request:q1", "requestId": "q1", "state": "resolved",
                    "resolution": { "by": "client", "answer": { "requestKind": "question", "answers": {
                        "pw": { "selected": [], "other": "hunter2" }, "name": { "selected": [], "other": "Ann" } } } } }));
            }
            if i == 20 {
                events.push(json!({ "type": "itemStarted", "item": { "id": "tool1", "turnId": "u1", "status": "inProgress",
                    "kind": "toolCall", "tool": "shell", "title": "ls", "input": {}, "output": "" } }));
            }
            if i > 20 {
                events.push(delta("tool1", "output", format!("line {i}\n")));
                events.push(delta("m1", "reasoning", "not applied".into()));
                events.push(delta("nowhere", "text", "unknown item".into()));
            }
        }
        events.push(msg("m1", "the final text", "completed"));
        events.push(msg("m2", "", "inProgress"));
        events.push(delta("m2", "text", "second".into()));
        events.push(json!({ "type": "requestChanged", "itemId": "request:q1", "requestId": "q1", "state": "resolved" }));
        events.push(json!({ "type": "turnCompleted", "turnId": "u1", "status": "completed" }));
        events.into_iter().enumerate().map(|(i, e)| event(i as u64 + 1, e)).collect()
    }

    fn stored(cache: &mut Cache) -> (Option<CachedThread>, Vec<(String, i64, String)>, i64) {
        let (t, th) = (TargetId::new("t"), ThreadId::new("th"));
        let rows = cache.conn.prepare("SELECT item_id, ord, item FROM items ORDER BY ord").unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().collect::<Result<_, _>>().unwrap();
        let bytes = cache.conn.query_row("SELECT bytes FROM thread_positions", [], |r| r.get(0)).unwrap();
        (cache.thread(&t, &th).unwrap(), rows, bytes)
    }

    #[test]
    fn a_batch_stores_exactly_what_its_events_one_by_one_store_and_never_a_secret() {
        let events = turn();
        let (t, th) = (TargetId::new("t"), ThreadId::new("th"));
        let dir = tempfile::tempdir().unwrap();
        let mut reference = Cache::open(&dir.path().join("one.sqlite")).unwrap();
        for e in &events {
            reference.commit_events(&t, &th, std::slice::from_ref(e), e.position_after()).unwrap();
        }
        let want = stored(&mut reference);
        let question = want.0.as_ref().unwrap().items.iter().find(|item| item.id.as_str() == "request:q1").unwrap();
        assert_eq!(question.status, hird_protocol::ItemStatus::Completed);
        assert!(!want.1.iter().any(|(_, _, item)| item.contains("hunter2")), "the secret is never written");
        assert!(want.1.iter().any(|(_, _, item)| item.contains("Ann")));
        for size in [2, 3, 7, 25, events.len()] {
            let mut cache = Cache::open(&dir.path().join(format!("b{size}.sqlite"))).unwrap();
            for batch in events.chunks(size) {
                cache.commit_events(&t, &th, batch, batch.last().unwrap().position_after()).unwrap();
            }
            assert_eq!(stored(&mut cache), want, "batches of {size}");
        }
        // A repeated, overlapping batch changes nothing.
        let mut cache = Cache::open(&dir.path().join("again.sqlite")).unwrap();
        cache.commit_events(&t, &th, &events[..30], events[29].position_after()).unwrap();
        cache.commit_events(&t, &th, &events[10..], events.last().unwrap().position_after()).unwrap();
        assert_eq!(stored(&mut cache), want);
    }
}

#[cfg(test)]
mod index_read_tests {
    use super::*;

    #[test]
    fn a_filtered_read_gives_the_kept_rows_whole_in_the_order_of_a_full_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(&dir.path().join("cache.sqlite")).unwrap();
        let target = TargetId::new("t");
        let rows: Vec<ThreadSummary> = (0..50).map(|i| {
            let mut v = serde_json::json!({ "id": format!("r{i:02}"), "title": format!("title \"{i}\" é"), "instance": "fake",
                "cwd": "/w", "state": if i % 2 == 0 { "idle" } else { "running" }, "control": "free", "originKind": "hird",
                "createdAt": "2026-01-01", "updatedAt": format!("2026-01-{:02}", 1 + i % 7) });
            if i % 5 == 0 { v["nativeId"] = serde_json::json!(format!("n-{i}")); }
            serde_json::from_value(v).unwrap()
        }).collect();
        cache.apply_index(&target, &rows, &[], &SyncToken::new("s"), true).unwrap();
        cache.apply_index(&TargetId::new("u"), &rows[..3], &[], &SyncToken::new("s"), true).unwrap();
        let all = cache.threads(&target).unwrap();
        assert_eq!(cache.threads_where(&target, |_, _, _, _| true).unwrap(), all);
        let mut seen = Vec::new();
        let some = cache.threads_where(&target, |id, native, title, state| {
            seen.push((id.to_owned(), native.map(str::to_owned), title.to_owned(), state.to_owned()));
            state == "running"
        }).unwrap();
        assert_eq!(some, all.iter().filter(|s| s.state.as_str() == "running").cloned().collect::<Vec<_>>());
        let expected: Vec<_> = all.iter().map(|s| (s.id.as_str().to_owned(), s.native_id.clone(), s.title.clone(), s.state.as_str().to_owned())).collect();
        assert_eq!(seen, expected, "each row's fields as its summary has them");
    }
}

#[cfg(test)]
mod project_icon_cache_tests {
    use super::*;

    #[test]
    fn cache_migration_keeps_offline_project_rows_and_variants_are_disposable() {
        let dir=tempfile::tempdir().unwrap();
        let db=dir.path().join("cache.sqlite");
        {
            let conn=Connection::open(&db).unwrap();
            conn.execute_batch(SCHEMA).unwrap();
            conn.execute_batch("PRAGMA user_version=3; INSERT INTO projects VALUES('offline','[]');").unwrap();
        }
        let mut cache=Cache::open(&db).unwrap();
        assert_eq!(cache.target_row_count(&TargetId::new("offline")).unwrap(),1);
        let data=vec![1;1024*1024];
        for i in 0..5 {
            cache.cache_project_icon_variant("key",&format!("d{i}"),64,&data).unwrap();
        }
        let reader=Cache::open_read_only(&db).unwrap();
        assert!(reader.project_icon_variant("key","d0",64).unwrap().is_none());
        assert_eq!(reader.project_icon_variant("key","d4",64).unwrap(),Some(data));
        cache.replace_project_icon_snapshot(Default::default()).unwrap();
        assert!(reader.project_icon_snapshot().unwrap().is_some());
        assert!(reader.project_icon_variant("key","d4",64).unwrap().is_none());
        cache.clear().unwrap();
        assert!(reader.project_icon_snapshot().unwrap().is_none());
    }
}
