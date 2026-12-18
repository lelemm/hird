//! The durable draft store (docs/05-threads.md#drafts--durable): unsent composer text, its
//! attachments, and the receipts of operations still in flight. User data, not cache — its own
//! file with its own migrations; "clear cache" and a cache schema change never touch it.
//!
//! A draft's clipboard images exist nowhere but in the window's memory, so their original
//! bytes are kept here too (docs/06-attachments.md#an-upload-belongs-to-one-target): as
//! *blobs*, one file each in `draft-blobs/` beside the database, described by a row. They go
//! when their draft is deleted (the message was sent, or the user emptied it).

#[path = "catalog.rs"]
mod catalog;

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest as _, Sha256};
use hird_protocol::{OpId, Sha256Hex, TargetId, ThreadId};

use crate::migrate::{self, MigrateError};
use crate::protocol::{Draft, DraftBlob, Operation, OperationState, ThreadTag, ThreadView, ViewSetParams};

/// Migrations, in order. Append only; never edit one that has shipped.
const MIGRATIONS: &[&str] = &[
    // 1: drafts and in-flight operations.
    r"
    CREATE TABLE drafts (
        key TEXT PRIMARY KEY,
        target_id TEXT,
        thread_id TEXT,
        text TEXT NOT NULL,
        attachments TEXT NOT NULL DEFAULT '[]',
        updated_at INTEGER NOT NULL
    );
    CREATE TABLE operations (
        op_id TEXT PRIMARY KEY,
        target_id TEXT NOT NULL,
        method TEXT NOT NULL,
        thread_id TEXT,
        state TEXT NOT NULL,
        created_at INTEGER NOT NULL
    );
    ",
    // 2: the threads' view preferences (D92): pin, mute (timed or not), dismiss.
    r"
    CREATE TABLE thread_view (
        target_id TEXT NOT NULL,
        thread_id TEXT NOT NULL,
        pinned INTEGER NOT NULL DEFAULT 0,
        muted INTEGER NOT NULL DEFAULT 0,
        muted_until TEXT,
        dismissed INTEGER NOT NULL DEFAULT 0,
        updated_at INTEGER NOT NULL,
        PRIMARY KEY (target_id, thread_id)
    );
    ",
    // 3: the original bytes of drafts' clipboard attachments (the bytes are files).
    r"
    CREATE TABLE draft_blobs (
        blob_id TEXT PRIMARY KEY,
        draft_key TEXT NOT NULL,
        name TEXT NOT NULL,
        media_type TEXT,
        size INTEGER NOT NULL,
        sha256 TEXT,
        complete INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL
    );
    CREATE INDEX draft_blobs_by_draft ON draft_blobs (draft_key);
    ",
    // 4: a turn ended while no window showed the thread (D114).
    r"
    ALTER TABLE thread_view ADD COLUMN unseen INTEGER NOT NULL DEFAULT 0;
    ",
    // 5: confirmed orchestration mode changes that have never been sent.
    "CREATE TABLE pending_modes (target TEXT NOT NULL, thread TEXT NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(target, thread));",
    // 6: skills owned by this user, retained across cache clears.
    "CREATE TABLE catalog_skills (id TEXT PRIMARY KEY, info TEXT NOT NULL, files TEXT NOT NULL);",
    "ALTER TABLE thread_view ADD COLUMN kept_as_thread INTEGER NOT NULL DEFAULT 0;",
    "ALTER TABLE thread_view ADD COLUMN settled INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE pr_merge_baseline (target_id TEXT NOT NULL, thread_id TEXT NOT NULL, branch_key TEXT NOT NULL, epoch TEXT NOT NULL, observations TEXT NOT NULL, PRIMARY KEY(target_id, thread_id, branch_key));",
    "CREATE TABLE mesh_settlements (target_id TEXT NOT NULL, thread_id TEXT NOT NULL, op_id TEXT NOT NULL, PRIMARY KEY(target_id, thread_id, op_id));",
    // "Tell me when it finishes" (P629): `notify` or `call`.
    "ALTER TABLE thread_view ADD COLUMN finish_notice TEXT;",
    // The user's thread tags: one list for the hub, and each thread's tag ids (a JSON array).
    "CREATE TABLE tags (id TEXT PRIMARY KEY, name TEXT NOT NULL, color TEXT NOT NULL, description TEXT NOT NULL DEFAULT '', position INTEGER NOT NULL, updated_at INTEGER NOT NULL);
     ALTER TABLE thread_view ADD COLUMN tags TEXT NOT NULL DEFAULT '[]';",
];

const DEVICE_BLOB_MAX_AGE_MS: i64 = 14 * 24 * 60 * 60 * 1_000;

/// A draft-store error.
#[derive(Debug, thiserror::Error)]
pub enum DraftsError {
    /// Opening or migrating.
    #[error(transparent)]
    Migrate(#[from] MigrateError),
    /// SQLite.
    #[error("drafts: {0}")]
    Sql(#[from] rusqlite::Error),
    /// JSON.
    #[error("drafts: {0}")]
    Json(#[from] serde_json::Error),
    /// A blob file.
    #[error("draft blob: {0}")]
    Io(#[from] std::io::Error),
    /// A blob request the store refuses; the message is shown as-is.
    #[error("{message}")]
    Blob {
        /// An attach error code (`limit_exceeded`, `blob_not_found`, `invalid_params`).
        code: &'static str,
        /// The message.
        message: String,
    },
}

fn refuse(code: &'static str, message: impl Into<String>) -> DraftsError {
    DraftsError::Blob { code, message: message.into() }
}

/// A blob still being written: its file, a running digest, and how much has arrived.
struct OpenBlob {
    file: std::fs::File,
    hash: Sha256,
    written: u64,
    size: u64,
}

impl std::fmt::Debug for OpenBlob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenBlob").field("written", &self.written).field("size", &self.size).finish_non_exhaustive()
    }
}

/// Volatile dialog stages use the existing bounded blob messages, but are never
/// rows or files in the durable draft store. A budget stays charged while an
/// upload worker owns the bytes, even after taking the stage out of the map.
const DIALOG_STAGE_FILE: u64 = 64 * 1024 * 1024;
const DIALOG_STAGE_TOTAL: u64 = 128 * 1024 * 1024;
const DIALOG_STAGE_COUNT: u64 = 64;

#[derive(Debug, Default)]
struct DialogStageBudget {
    bytes: std::sync::atomic::AtomicU64,
    count: std::sync::atomic::AtomicU64,
}

pub(crate) struct DialogStage {
    pub meta: DraftBlob,
    pub bytes: Vec<u8>,
    expires: std::time::Instant,
    complete: bool,
    budget: std::sync::Arc<DialogStageBudget>,
}

impl std::fmt::Debug for DialogStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DialogStage").field("size", &self.meta.size).finish_non_exhaustive()
    }
}

impl Drop for DialogStage {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering::Relaxed;
        self.budget.bytes.fetch_sub(self.meta.size, Relaxed);
        self.budget.count.fetch_sub(1, Relaxed);
    }
}

/// The draft store.
#[derive(Debug)]
pub struct DraftStore {
    conn: Connection,
    blob_dir: PathBuf,
    open_blobs: HashMap<String, OpenBlob>,
    dialog_stages: HashMap<String, DialogStage>,
    dialog_budget: std::sync::Arc<DialogStageBudget>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

impl DraftStore {
    /// Opens the store, running any pending migrations and sweeping abandoned blobs.
    pub fn open(path: &Path) -> Result<Self, DraftsError> {
        let conn = migrate::open(path, "drafts", MIGRATIONS)?;
        let blob_dir = path.parent().unwrap_or_else(|| Path::new(".")).join("draft-blobs");
        let mut store = Self { conn, blob_dir, open_blobs: HashMap::new(), dialog_stages: HashMap::new(), dialog_budget: Default::default() };
        store.sweep_blobs()?;
        Ok(store)
    }

    /// Where blob files live.
    pub fn blob_dir(&self) -> &Path {
        &self.blob_dir
    }

    /// The schema this build migrates to.
    pub fn schema() -> usize {
        MIGRATIONS.len()
    }

    /// Stores a draft (replacing one with the same key). Returns it as stored.
    pub fn put(&mut self, draft: &Draft) -> Result<Draft, DraftsError> {
        let mut draft = draft.clone();
        draft.updated_at_ms = now_ms();
        self.conn.execute(
            "INSERT OR REPLACE INTO drafts (key, target_id, thread_id, text, attachments, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                draft.key,
                draft.target.as_ref().map(TargetId::as_str),
                draft.thread_id.as_ref().map(ThreadId::as_str),
                draft.text,
                serde_json::to_string(&draft.attachments)?,
                draft.updated_at_ms
            ],
        )?;
        Ok(draft)
    }

    /// Deletes a draft (sent, or emptied by the user), and its blobs.
    pub fn delete(&mut self, key: &str) -> Result<(), DraftsError> {
        self.conn.execute("DELETE FROM drafts WHERE key = ?1", params![key])?;
        let ids: Vec<String> = {
            let mut stmt = self.conn.prepare("SELECT blob_id FROM draft_blobs WHERE draft_key = ?1")?;
            let rows = stmt.query_map(params![key], |r| r.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        for id in ids {
            self.blob_delete(&id)?;
        }
        Ok(())
    }

    /// One draft.
    pub fn get(&self, key: &str) -> Result<Option<Draft>, DraftsError> {
        let row = self
            .conn
            .query_row(
                "SELECT key, target_id, thread_id, text, attachments, updated_at FROM drafts WHERE key = ?1",
                params![key],
                draft_row,
            )
            .optional()?;
        row.map(finish_draft).transpose()
    }

    /// Every draft, most recent first.
    pub fn list(&self) -> Result<Vec<Draft>, DraftsError> {
        let mut stmt = self
            .conn
            .prepare("SELECT key, target_id, thread_id, text, attachments, updated_at FROM drafts ORDER BY updated_at DESC")?;
        let rows = stmt.query_map([], draft_row)?;
        rows.map(|r| finish_draft(r?)).collect()
    }

    /// Save the latest unsent choice for this destination.
    pub fn queue_mode(&mut self, target: &TargetId, change: &hird_protocol::ThreadSetModeParams) -> Result<(), DraftsError> {
        self.conn.execute("INSERT OR REPLACE INTO pending_modes VALUES (?1, ?2, ?3)",
            params![target.as_str(), change.thread_id.as_str(), serde_json::to_string(change)?])?;
        Ok(())
    }

    /// A connection disappeared before handoff. Keep a newer outstanding choice, if any.
    pub fn restore_unsent_mode(&mut self, target: &TargetId, change: &hird_protocol::ThreadSetModeParams) -> Result<(), DraftsError> {
        let tx = self.conn.transaction()?;
        tx.execute("INSERT OR IGNORE INTO pending_modes VALUES (?1, ?2, ?3)",
            params![target.as_str(), change.thread_id.as_str(), serde_json::to_string(change)?])?;
        tx.execute("DELETE FROM operations WHERE op_id=?1", [change.op_id.as_str()])?;
        tx.commit()?;
        Ok(())
    }

    /// Move unsent changes to ordinary in-flight receipts before handing them to the transport.
    pub fn claim_modes(&mut self, target: &TargetId) -> Result<Vec<hird_protocol::ThreadSetModeParams>, DraftsError> {
        let tx = self.conn.transaction()?;
        let changes: Vec<hird_protocol::ThreadSetModeParams> = {
            let mut stmt = tx.prepare("SELECT payload FROM pending_modes WHERE target=?1 ORDER BY rowid")?;
            let rows = stmt.query_map([target.as_str()], |r| r.get::<_, String>(0))?;
            rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect::<Result<_, DraftsError>>()?
        };
        for p in &changes {
            tx.execute("INSERT INTO operations VALUES (?1, ?2, 'thread/setMode', ?3, 'sent', ?4)",
                params![p.op_id.as_str(), target.as_str(), p.thread_id.as_str(), now_ms()])?;
        }
        tx.execute("DELETE FROM pending_modes WHERE target=?1", [target.as_str()])?;
        tx.commit()?;
        Ok(changes)
    }

    /// Records a routed state-changing operation as sent. Only identifiers are stored — never
    /// the params, which may carry a secret answer.
    pub fn op_sent(&mut self, op: &OpId, target: &TargetId, method: &str, thread: Option<&ThreadId>) -> Result<(), DraftsError> {
        self.conn.execute(
            "INSERT OR REPLACE INTO operations (op_id, target_id, method, thread_id, state, created_at) VALUES (?1, ?2, ?3, ?4, 'sent', ?5)",
            params![op.as_str(), target.as_str(), method, thread.map(ThreadId::as_str), now_ms()],
        )?;
        Ok(())
    }

    /// The operation's outcome is known (the answer reached the window): forget it.
    pub fn op_done(&mut self, op: &OpId) -> Result<(), DraftsError> {
        self.conn.execute("DELETE FROM operations WHERE op_id = ?1", params![op.as_str()])?;
        Ok(())
    }

    /// The connection dropped before the answer: the outcome is uncertain.
    pub fn op_uncertain(&mut self, op: &OpId) -> Result<(), DraftsError> {
        self.conn.execute("UPDATE operations SET state = 'uncertain' WHERE op_id = ?1", params![op.as_str()])?;
        Ok(())
    }

    /// Every operation still in the store. Operations left `sent` by a hub that stopped are
    /// reported as uncertain.
    pub fn operations(&self) -> Result<Vec<Operation>, DraftsError> {
        let mut stmt =
            self.conn.prepare("SELECT op_id, target_id, method, thread_id, state, created_at FROM operations ORDER BY created_at")?;
        let rows = stmt.query_map([], |r| {
            Ok(Operation {
                op_id: OpId::new(r.get::<_, String>(0)?),
                target: TargetId::new(r.get::<_, String>(1)?),
                method: r.get(2)?,
                thread_id: r.get::<_, Option<String>>(3)?.map(ThreadId::new),
                state: if r.get::<_, String>(4)? == "sent" { OperationState::Sent } else { OperationState::Uncertain },
                created_at_ms: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// At start-up: anything still `sent` was in flight when the previous hub stopped.
    pub fn mark_all_uncertain(&mut self) -> Result<(), DraftsError> {
        self.conn.execute("UPDATE operations SET state = 'uncertain' WHERE state = 'sent'", [])?;
        Ok(())
    }

    // ── View preferences (D92) ─────────────────────────────────────────────────────────

    /// Every thread's view preferences.
    pub fn views(&self) -> Result<Vec<ThreadView>, DraftsError> {
        let mut stmt = self.conn.prepare("SELECT target_id, thread_id, pinned, muted, muted_until, dismissed, unseen, kept_as_thread, settled, finish_notice, tags FROM thread_view ORDER BY target_id, thread_id")?;
        let rows = stmt.query_map([], view_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub(crate) fn view(&self, target: &TargetId, thread: &ThreadId) -> Result<ThreadView, DraftsError> {
        let found = self
            .conn
            .query_row(
                "SELECT target_id, thread_id, pinned, muted, muted_until, dismissed, unseen, kept_as_thread, settled, finish_notice, tags FROM thread_view WHERE target_id = ?1 AND thread_id = ?2",
                params![target.as_str(), thread.as_str()],
                view_row,
            )
            .optional()?;
        Ok(found.unwrap_or_else(|| ThreadView { target: target.clone(), thread_id: thread.clone(), ..ThreadView::default() }))
    }

    fn write_view(&self, v: &ThreadView) -> Result<(), DraftsError> {
        if v.is_empty() {
            self.conn.execute("DELETE FROM thread_view WHERE target_id = ?1 AND thread_id = ?2", params![v.target.as_str(), v.thread_id.as_str()])?;
        } else {
            self.conn.execute(
                "INSERT OR REPLACE INTO thread_view (target_id, thread_id, pinned, muted, muted_until, dismissed, unseen, kept_as_thread, settled, updated_at, finish_notice, tags) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![v.target.as_str(), v.thread_id.as_str(), i64::from(v.pinned), i64::from(v.muted), v.muted_until, i64::from(v.dismissed), i64::from(v.unseen), i64::from(v.kept_as_thread), i64::from(v.settled), now_ms(), v.finish_notice.as_ref().map(|n| n.as_str().to_owned()), serde_json::to_string(&v.tags)?],
            )?;
        }
        Ok(())
    }

    /// Applies patches in one transaction; returns each entry as it is now.
    pub fn set_views(&mut self, patches: &[ViewSetParams]) -> Result<Vec<ThreadView>, DraftsError> {
        let tx = self.conn.unchecked_transaction()?;
        let mut out = Vec::new();
        let known: HashSet<String> = if patches.iter().any(|p| p.tags.is_some()) {
            self.tags()?.into_iter().map(|t| t.id).collect()
        } else {
            HashSet::new()
        };
        for p in patches {
            let mut v = self.view(&p.target, &p.thread_id)?;
            if let Some(tags) = &p.tags {
                let mut seen = HashSet::new();
                v.tags = tags.iter().filter(|id| known.contains(*id) && seen.insert(id.as_str())).cloned().collect();
            }
            if let Some(x) = p.pinned {
                v.pinned = x;
            }
            if let Some(x) = p.dismissed {
                v.dismissed = x;
            }
            if let Some(x) = p.unseen {
                v.unseen = x;
            }
            if let Some(x) = p.settled {
                v.settled = x;
            }
            if let Some(x) = p.kept_as_thread {
                v.kept_as_thread = x;
            }
            if let Some(x) = &p.finish_notice {
                v.finish_notice = x.clone();
            }
            if let Some(x) = p.muted {
                v.muted = x;
                if !x {
                    v.muted_until = None;
                }
            }
            if let Some(until) = &p.muted_until {
                v.muted_until = if v.muted { until.clone() } else { None };
            }
            self.write_view(&v)?;
            out.push(v);
        }
        tx.commit()?;
        Ok(out)
    }

    // ── Thread tags ────────────────────────────────────────────────────────────────────

    /// Every tag, in the user's order.
    pub fn tags(&self) -> Result<Vec<ThreadTag>, DraftsError> {
        let mut stmt = self.conn.prepare("SELECT id, name, color, description FROM tags ORDER BY position, id")?;
        let rows = stmt.query_map([], |r| Ok(ThreadTag { id: r.get(0)?, name: r.get(1)?, color: r.get(2)?, description: r.get(3)? }))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Adds a tag (last in the list) or changes one in place. Names are unique, ignoring case.
    pub fn put_tag(&mut self, tag: ThreadTag) -> Result<ThreadTag, DraftsError> {
        let tag = tag.normalized().map_err(|m| refuse("invalid_params", m))?;
        let tags = self.tags()?;
        let lower = tag.name.to_lowercase();
        if tags.iter().any(|t| t.id != tag.id && t.name.to_lowercase() == lower) {
            return Err(refuse("invalid_params", format!("There is already a tag named {}.", tag.name)));
        }
        let position = match tags.iter().position(|t| t.id == tag.id) {
            Some(_) => None,
            None if tags.len() >= crate::protocol::TAGS_MAX => {
                return Err(refuse("limit_exceeded", format!("HIRD keeps at most {} tags.", crate::protocol::TAGS_MAX)));
            }
            // After the last, even when a deleted tag left a gap (a count would reuse a position).
            None => Some(self.conn.query_row("SELECT COALESCE(MAX(position) + 1, 0) FROM tags", [], |r| r.get::<_, i64>(0))?),
        };
        match position {
            Some(position) => self.conn.execute(
                "INSERT INTO tags (id, name, color, description, position, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![tag.id, tag.name, tag.color, tag.description, position, now_ms()],
            )?,
            None => self.conn.execute(
                "UPDATE tags SET name = ?2, color = ?3, description = ?4, updated_at = ?5 WHERE id = ?1",
                params![tag.id, tag.name, tag.color, tag.description, now_ms()],
            )?,
        };
        Ok(tag)
    }

    /// Deletes a tag and takes it off every thread; returns the threads that changed, as they
    /// are now. Deleting a tag that is not there changes nothing.
    pub fn delete_tag(&mut self, id: &str) -> Result<Vec<ThreadView>, DraftsError> {
        let tx = self.conn.unchecked_transaction()?;
        let mut changed = Vec::new();
        if self.conn.execute("DELETE FROM tags WHERE id = ?1", params![id])? > 0 {
            for mut v in self.views()? {
                let before = v.tags.len();
                v.tags.retain(|t| t != id);
                if v.tags.len() != before {
                    self.write_view(&v)?;
                    changed.push(v);
                }
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Persist the agent's settlement and its operation receipt atomically.
    pub fn mesh_settle(&mut self, target: &TargetId, thread: &ThreadId, op: &OpId, unseen: bool) -> Result<Option<ThreadView>, DraftsError> {
        let tx = self.conn.unchecked_transaction()?;
        let inserted = tx.execute("INSERT OR IGNORE INTO mesh_settlements (target_id, thread_id, op_id) VALUES (?1, ?2, ?3)",
            params![target.as_str(), thread.as_str(), op.as_str()])?;
        if inserted == 0 {
            return Ok(None);
        }
        let mut view = self.view(target, thread)?;
        view.settled = true;
        view.unseen |= unseen;
        self.write_view(&view)?;
        tx.commit()?;
        Ok(Some(view))
    }

    /// Record successful observations and settle in the same transaction, so a restart
    /// cannot replay a merge the user has already manually unsettled.
    pub(crate) fn observe_prs(&mut self, target: &TargetId, thread: &ThreadId, epoch: &str,
        result: &hird_protocol::ForgePrsResult) -> Result<Option<ThreadView>, DraftsError> {
        use hird_protocol::{ForgeCapability, PrState};
        let (Some(repo), Some(branch)) = (&result.access.repo, &result.branch) else { return Ok(None) };
        if result.error.is_some() || result.at.is_none() || !result.access.capabilities.contains(&ForgeCapability::PrList)
            || result.default_branch.as_ref() == Some(branch) { return Ok(None); }
        let key = serde_json::json!([repo.host, repo.slug, branch]).to_string();
        let tx = self.conn.unchecked_transaction()?;
        let old: Option<String> = self.conn.query_row(
            "SELECT observations FROM pr_merge_baseline WHERE target_id=?1 AND thread_id=?2 AND branch_key=?3 AND epoch=?4",
            params![target.as_str(), thread.as_str(), key, epoch], |row| row.get(0)).optional()?;
        // Keep observations even when the forge's bounded list omits an older PR.
        let mut seen: std::collections::BTreeMap<u64, PrState> = old
            .as_deref().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
        let mut merged = false;
        for pr in &result.prs {
            if matches!(pr.state, PrState::Unknown(_)) { continue; }
            let previous = seen.get(&pr.number);
            if previous == Some(&PrState::Merged) { continue; }
            merged |= pr.state == PrState::Merged && previous.is_some();
            seen.insert(pr.number, pr.state.clone());
        }
        self.conn.execute("INSERT OR REPLACE INTO pr_merge_baseline(target_id,thread_id,branch_key,epoch,observations) VALUES (?1,?2,?3,?4,?5)",
            params![target.as_str(),thread.as_str(),key,epoch,serde_json::to_string(&seen).expect("PR states serialize")])?;
        let mut changed = None;
        if merged {
            let mut view = self.view(target, thread)?;
            if !view.settled {
                view.settled = true;
                self.write_view(&view)?;
                changed = Some(view);
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// An accepted user message reopens the thread, including when queued.
    pub(crate) fn unsettle_on_send(&mut self, target: &TargetId, thread: &ThreadId) -> Result<Option<ThreadView>, DraftsError> {
        let mut view = self.view(target, thread)?;
        if !view.settled {
            return Ok(None);
        }
        view.settled = false;
        self.write_view(&view)?;
        Ok(Some(view))
    }

    /// A thread is gone from its target: its pin, mute, unseen mark and "Tell me when it
    /// finishes" go. A dismissal stays
    /// — a thread trimmed by the target's discovery caps may come back and must stay hidden.
    pub fn view_thread_removed(&mut self, target: &TargetId, thread: &ThreadId) -> Result<Option<ThreadView>, DraftsError> {
        self.conn.execute("DELETE FROM pr_merge_baseline WHERE target_id=?1 AND thread_id=?2", params![target.as_str(), thread.as_str()])?;
        let mut v = self.view(target, thread)?;
        if v.is_empty() || !(v.pinned || v.muted || v.unseen || v.settled || v.finish_notice.is_some() || !v.tags.is_empty()) {
            return Ok(None);
        }
        v.tags.clear();
        v.pinned = false;
        v.settled = false;
        v.muted = false;
        v.unseen = false;
        v.muted_until = None;
        v.finish_notice = None;
        self.write_view(&v)?;
        Ok(Some(v))
    }

    /// A target was removed: every entry of it goes.
    pub fn view_remove_target(&mut self, target: &TargetId) -> Result<(), DraftsError> {
        self.conn.execute("DELETE FROM mesh_settlements WHERE target_id = ?1", [target.as_str()])?;
        self.conn.execute("DELETE FROM pending_modes WHERE target = ?1", [target.as_str()])?;
        self.conn.execute("DELETE FROM pr_merge_baseline WHERE target_id = ?1", [target.as_str()])?;
        self.conn.execute("DELETE FROM thread_view WHERE target_id = ?1", params![target.as_str()])?;
        Ok(())
    }

    // ── Blobs: a draft's clipboard bytes ────────────────────────────────────────────────

    fn blob_file(&self, id: &str, partial: bool) -> PathBuf {
        self.blob_dir.join(if partial { format!("{id}.partial") } else { id.to_owned() })
    }

    /// On startup, remove expired device blobs, unfinished blobs, and files no row describes.
    fn sweep_blobs(&mut self) -> Result<(), DraftsError> {
        self.expire_device_blobs(&HashSet::new())?;
        self.conn.execute("DELETE FROM draft_blobs WHERE complete = 0", [])?;
        let Ok(entries) = std::fs::read_dir(&self.blob_dir) else { return Ok(()) };
        let known: HashSet<String> = {
            let mut stmt = self.conn.prepare("SELECT blob_id FROM draft_blobs")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !known.contains(&name) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        Ok(())
    }

    /// Device drafts have no row in the hub, nor do imports left unfinished (`import/…`, P445).
    /// Reclaim old bytes even if the hub stays running,
    /// keeping blobs that are currently feeding a target upload.
    pub(crate) fn expire_device_blobs(&mut self, uploading: &HashSet<String>) -> Result<(), DraftsError> {
        self.dialog_stages.retain(|_, stage| stage.expires > std::time::Instant::now());
        let cutoff = now_ms() - DEVICE_BLOB_MAX_AGE_MS;
        let expired: Vec<String> = {
            let mut stmt = self.conn.prepare(
                "SELECT blob_id FROM draft_blobs WHERE (draft_key GLOB 'device/*' OR draft_key GLOB 'import/*') AND created_at < ?1",
            )?;
            let rows = stmt.query_map([cutoff], |r| r.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        for id in expired.into_iter().filter(|id| !uploading.contains(id)) {
            self.open_blobs.remove(&id);
            if let Err(error) = self.remove_blob_files(&id) {
                // Keep the row so a later sweep can retry a file held by another process.
                crate::core::log(format!("cannot expire device draft blob {id}: {error}"));
                continue;
            }
            self.conn.execute("DELETE FROM draft_blobs WHERE blob_id = ?1", params![id])?;
        }
        Ok(())
    }

    /// Starts a blob of `size` bytes (at most `max` bytes) for a draft.
    pub fn blob_begin(&mut self, draft: &str, name: &str, media_type: Option<&str>, size: u64, max: u64) -> Result<String, DraftsError> {
        if size > max {
            return Err(refuse("limit_exceeded", format!("a pasted attachment is limited to {} (this one is {})", human(max), human(size))));
        }
        if name.trim().is_empty() {
            return Err(refuse("invalid_params", "a blob needs a name"));
        }
        if draft.starts_with("device/dialog/") {
            use std::sync::atomic::Ordering::Relaxed;
            self.dialog_stages.retain(|_, stage| stage.expires > std::time::Instant::now());
            if size > DIALOG_STAGE_FILE || size + self.dialog_budget.bytes.load(Relaxed) > DIALOG_STAGE_TOTAL
                || self.dialog_budget.count.load(Relaxed) >= DIALOG_STAGE_COUNT {
                return Err(refuse("limit_exceeded", "Dialog staging is limited to 64 MiB per file, 128 MiB and 64 files together."));
            }
            let id = crate::settings::new_id("dialog_blob");
            self.dialog_budget.bytes.fetch_add(size, Relaxed);
            self.dialog_budget.count.fetch_add(1, Relaxed);
            let stage = DialogStage {
                meta: DraftBlob { blob_id: id.clone(), draft: draft.to_owned(), name: name.to_owned(),
                    media_type: media_type.map(str::to_owned), size, sha256: Sha256Hex::new("") },
                bytes: Vec::with_capacity(size as usize),
                expires: std::time::Instant::now() + std::time::Duration::from_secs(600),
                complete: false, budget: self.dialog_budget.clone(),
            };
            self.dialog_stages.insert(id.clone(), stage);
            return Ok(id);
        }
        crate::paths::ensure_private_dir(&self.blob_dir)?;
        let id = crate::settings::new_id("b");
        let file = std::fs::OpenOptions::new().write(true).create_new(true).open(self.blob_file(&id, true))?;
        self.conn.execute(
            "INSERT INTO draft_blobs (blob_id, draft_key, name, media_type, size, complete, created_at) VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)",
            params![id, draft, name, media_type, i64::try_from(size).unwrap_or(i64::MAX), now_ms()],
        )?;
        self.open_blobs.insert(id.clone(), OpenBlob { file, hash: Sha256::new(), written: 0, size });
        Ok(id)
    }

    /// Appends the next chunk. Chunks must arrive in order and not pass the declared size.
    pub fn blob_append(&mut self, id: &str, offset: u64, bytes: &[u8]) -> Result<u64, DraftsError> {
        if let Some(stage) = self.dialog_stages.get_mut(id) {
            if stage.expires <= std::time::Instant::now() || stage.complete || offset != stage.bytes.len() as u64
                || bytes.len() as u64 > stage.meta.size.saturating_sub(offset) {
                return Err(refuse("invalid_params", "Invalid or expired dialog staging chunk."));
            }
            stage.bytes.extend_from_slice(bytes);
            return Ok(stage.bytes.len() as u64);
        }
        let blob = self.open_blobs.get_mut(id).ok_or_else(|| refuse("blob_not_found", format!("no blob {id} is being written")))?;
        if offset != blob.written {
            return Err(refuse("invalid_params", format!("expected the chunk at offset {}, got {offset}", blob.written)));
        }
        if blob.written + bytes.len() as u64 > blob.size {
            return Err(refuse("invalid_params", format!("more bytes than the declared {}", blob.size)));
        }
        blob.file.write_all(bytes)?;
        blob.hash.update(bytes);
        blob.written += bytes.len() as u64;
        Ok(blob.written)
    }

    /// Finishes a blob: every declared byte has arrived. It is durable from here on.
    pub fn blob_end(&mut self, id: &str) -> Result<DraftBlob, DraftsError> {
        if self.dialog_stages.contains_key(id) {
            let valid = self.dialog_stages.get(id).is_some_and(|s| !s.complete && s.expires > std::time::Instant::now() && s.bytes.len() as u64 == s.meta.size);
            if !valid {
                self.dialog_stages.remove(id);
                return Err(refuse("invalid_params", "Incomplete or expired dialog staging upload."));
            }
            let stage = self.dialog_stages.get_mut(id).unwrap();
            stage.meta.sha256 = Sha256Hex::new(hex(&Sha256::digest(&stage.bytes)));
            stage.complete = true;
            return Ok(stage.meta.clone());
        }
        let blob = self.open_blobs.remove(id).ok_or_else(|| refuse("blob_not_found", format!("no blob {id} is being written")))?;
        if blob.written != blob.size {
            let _ = self.blob_delete(id);
            return Err(refuse("invalid_params", format!("received {} bytes of the declared {}", blob.written, blob.size)));
        }
        blob.file.sync_all()?;
        drop(blob.file);
        let sha = hex(&blob.hash.finalize());
        std::fs::rename(self.blob_file(id, true), self.blob_file(id, false))?;
        self.conn.execute("UPDATE draft_blobs SET complete = 1, sha256 = ?2 WHERE blob_id = ?1", params![id, sha])?;
        self.blob(id)?.map(|(b, _)| b).ok_or_else(|| refuse("blob_not_found", format!("no blob {id}")))
    }

    /// Take a complete volatile stage only for its matching request. The stage's
    /// budget is released when the last worker reference is dropped.
    pub(crate) fn take_dialog_stage(&mut self, id: &str, scope_prefix: &str) -> Option<DialogStage> {
        if !self.dialog_stages.get(id).is_some_and(|s| s.complete && s.expires > std::time::Instant::now() && s.meta.draft.starts_with(scope_prefix)) {
            return None;
        }
        self.dialog_stages.remove(id)
    }

    /// A complete blob and its file.
    pub fn blob(&self, id: &str) -> Result<Option<(DraftBlob, PathBuf)>, DraftsError> {
        let found = self
            .conn
            .query_row(
                "SELECT blob_id, draft_key, name, media_type, size, sha256 FROM draft_blobs WHERE blob_id = ?1 AND complete = 1",
                params![id],
                blob_row,
            )
            .optional()?;
        Ok(found.map(|b| {
            let file = self.blob_file(&b.blob_id, false);
            (b, file)
        }))
    }

    /// Complete blobs, of one draft or all, oldest first.
    pub fn blobs(&self, draft: Option<&str>) -> Result<Vec<DraftBlob>, DraftsError> {
        let mut stmt = self.conn.prepare(
            "SELECT blob_id, draft_key, name, media_type, size, sha256 FROM draft_blobs
             WHERE complete = 1 AND (?1 IS NULL OR draft_key = ?1) ORDER BY created_at, blob_id",
        )?;
        let rows = stmt.query_map(params![draft], blob_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Forgets a blob (finished or not) and removes its file.
    pub fn blob_delete(&mut self, id: &str) -> Result<(), DraftsError> {
        if id.starts_with("dialog_blob") { self.dialog_stages.remove(id); return Ok(()); }
        // An id names a file in the blob folder: one this store made (`new_id`), never a path.
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
            return Err(refuse("invalid_params", format!("{id:?} is not a blob id")));
        }
        self.open_blobs.remove(id);
        self.conn.execute("DELETE FROM draft_blobs WHERE blob_id = ?1", params![id])?;
        self.remove_blob_files(id)?;
        Ok(())
    }

    fn remove_blob_files(&self, id: &str) -> std::io::Result<()> {
        for partial in [true, false] {
            match std::fs::remove_file(self.blob_file(id, partial)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Flushes the write-ahead log.
    pub fn checkpoint(&mut self) -> Result<(), DraftsError> {
        self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }

    /// A consistent copy of the store into `dest`, for moving the hub (docs/15-hub-transfer.md).
    pub(crate) fn snapshot_into(&self, dest: &std::path::Path) -> Result<(), String> {
        crate::transfer::vacuum_into(&self.conn, dest)
    }
}

type DraftRow = (String, Option<String>, Option<String>, String, String, i64);

fn draft_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DraftRow> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
}

fn finish_draft((key, target, thread, text, attachments, updated): DraftRow) -> Result<Draft, DraftsError> {
    Ok(Draft {
        key,
        target: target.map(TargetId::new),
        thread_id: thread.map(ThreadId::new),
        text,
        attachments: serde_json::from_str(&attachments)?,
        updated_at_ms: updated,
    })
}

fn blob_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DraftBlob> {
    Ok(DraftBlob {
        blob_id: r.get(0)?,
        draft: r.get(1)?,
        name: r.get(2)?,
        media_type: r.get(3)?,
        size: u64::try_from(r.get::<_, i64>(4)?).unwrap_or(0),
        sha256: Sha256Hex::new(r.get::<_, Option<String>>(5)?.unwrap_or_default()),
    })
}

/// Lowercase hex.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// A byte count for a message ("64 MiB").
pub(crate) fn human(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB {
        let tenths = bytes * 10 / MIB;
        if tenths.is_multiple_of(10) { format!("{} MiB", tenths / 10) } else { format!("{}.{} MiB", tenths / 10, tenths % 10) }
    } else if bytes >= 1024 {
        format!("{} KiB", bytes / 1024)
    } else {
        format!("{bytes} bytes")
    }
}

fn view_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ThreadView> {
    Ok(ThreadView {
        target: TargetId::new(r.get::<_, String>(0)?),
        thread_id: ThreadId::new(r.get::<_, String>(1)?),
        pinned: r.get::<_, i64>(2)? != 0,
        muted: r.get::<_, i64>(3)? != 0,
        muted_until: r.get(4)?,
        dismissed: r.get::<_, i64>(5)? != 0,
        unseen: r.get::<_, i64>(6)? != 0,
        kept_as_thread: r.get::<_, i64>(7)? != 0,
        settled: r.get::<_, i64>(8)? != 0,
        finish_notice: r.get::<_, Option<String>>(9)?.map(|n| hird_protocol::attach::FinishNotice::from(n.as_str())),
        tags: serde_json::from_str(&r.get::<_, String>(10)?).unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_one_list_and_deleting_one_takes_it_off_every_thread() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drafts.db");
        let mut db = DraftStore::open(&path).unwrap();
        let tag = |id: &str, name: &str| ThreadTag { id: id.into(), name: name.into(), color: "#FF0000".into(), description: " why ".into() };
        let stored = db.put_tag(tag("a", "Bug")).unwrap();
        assert_eq!((stored.color.as_str(), stored.description.as_str()), ("#ff0000", "why"));
        db.put_tag(tag("b", "Review")).unwrap();
        assert!(db.put_tag(tag("c", "bug")).is_err(), "names are unique ignoring case");
        assert!(db.put_tag(ThreadTag { color: "red".into(), ..tag("d", "Later") }).is_err());
        let one = ViewSetParams { target: TargetId::new("t"), thread_id: ThreadId::new("one"),
            tags: Some(vec!["b".into(), "a".into(), "gone".into(), "a".into()]), ..Default::default() };
        let two = ViewSetParams { thread_id: ThreadId::new("two"), tags: Some(vec!["a".into()]), ..one.clone() };
        let views = db.set_views(&[one, two]).unwrap();
        assert_eq!(views[0].tags, ["b", "a"], "unknown ids and repeats are dropped");
        assert!(views[0].keeps());
        db.put_tag(tag("a", "Defect")).unwrap();
        drop(db);
        let mut db = DraftStore::open(&path).unwrap();
        assert_eq!(db.tags().unwrap().iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Defect", "Review"]);
        let changed = db.delete_tag("a").unwrap();
        assert_eq!(changed.len(), 2);
        let views = db.views().unwrap();
        assert_eq!(views.len(), 1, "a thread left with no preference has no entry");
        assert_eq!(views[0].tags, ["b"]);
    }

    #[test]
    fn a_new_tag_goes_after_the_last_even_after_a_delete() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = DraftStore::open(&dir.path().join("drafts.db")).unwrap();
        let tag = |id: &str, name: &str| ThreadTag { id: id.into(), name: name.into(), color: "#00ff00".into(), description: String::new() };
        for (id, name) in [("a", "A"), ("b", "B"), ("c", "C")] {
            db.put_tag(tag(id, name)).unwrap();
        }
        db.delete_tag("a").unwrap();
        // An id that sorts before "c": a tie on position would list it before C.
        db.put_tag(tag("0d", "D")).unwrap();
        let names: Vec<String> = db.tags().unwrap().into_iter().map(|t| t.name).collect();
        assert_eq!(names, ["B", "C", "D"], "D is last, not tied with C at position 2");
    }

    #[test]
    fn a_thread_gone_from_its_target_loses_its_tags_and_its_entry() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = DraftStore::open(&dir.path().join("drafts.db")).unwrap();
        db.put_tag(ThreadTag { id: "a".into(), name: "A".into(), color: "#00ff00".into(), description: String::new() }).unwrap();
        let (target, thread) = (TargetId::new("t"), ThreadId::new("gone"));
        db.set_views(&[ViewSetParams { target: target.clone(), thread_id: thread.clone(), tags: Some(vec!["a".into()]), ..Default::default() }]).unwrap();
        let changed = db.view_thread_removed(&target, &thread).unwrap().expect("the entry changes");
        assert!(changed.tags.is_empty() && !changed.keeps());
        assert!(db.views().unwrap().is_empty(), "nothing is kept for a thread that is gone");
    }

    #[test]
    fn settled_preferences_survive_restart_and_preserve_pin_and_mute() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drafts.db");
        let mut db = DraftStore::open(&path).unwrap();
        let mut patch = ViewSetParams { target: TargetId::new("remote"), thread_id: ThreadId::new("thread"),
            settled: Some(true), pinned: Some(true), muted: Some(true), ..Default::default() };
        let view = db.set_views(&[patch.clone()]).unwrap().pop().unwrap();
        assert!(view.settled && view.pinned && view.muted && view.keeps());
        drop(db);
        let mut db = DraftStore::open(&path).unwrap();
        assert_eq!(db.views().unwrap(), vec![view]);
        patch.settled = Some(false);
        patch.pinned = None;
        patch.muted = None;
        let view = db.set_views(&[patch.clone()]).unwrap().pop().unwrap();
        assert!(!view.settled && view.pinned && view.muted);
        patch.settled = Some(true);
        patch.pinned = Some(false);
        patch.muted = Some(false);
        let view = db.set_views(&[patch.clone()]).unwrap().pop().unwrap();
        assert!(view.keeps() && !view.is_empty());
        patch.settled = Some(false);
        db.set_views(&[patch]).unwrap();
        assert!(db.views().unwrap().is_empty());
    }

    #[test]
    fn merge_baseline_is_durable_and_does_not_repeat_after_unsettle() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drafts.db");
        let target = TargetId::new("t");
        let thread = ThreadId::new("one");
        let mut result: hird_protocol::ForgePrsResult = serde_json::from_value(serde_json::json!({
            "root": "/repo", "branch": "feature", "defaultBranch": "main", "at": "2026-12-07T12:00:00Z",
            "access": {"repo": {"kind": "github", "host": "github.com", "slug": "a/b", "webUrl": "https://github.com/a/b"}, "capabilities": ["prList"]},
            "prs": [{"number": 1, "title": "old", "state": "merged", "url":"https://github.com/a/b/pull/1", "head":"feature", "base":"main"},
                    {"number": 2, "title": "new", "state": "open", "url":"https://github.com/a/b/pull/2", "head":"feature", "base":"main"}]
        })).unwrap();
        let mut db = DraftStore::open(&path).unwrap();
        assert!(db.observe_prs(&target, &thread, "epoch", &result).unwrap().is_none());
        drop(db);
        let mut db = DraftStore::open(&path).unwrap();
        result.prs[1].state = hird_protocol::PrState::Merged;
        result.error = Some("offline".into());
        assert!(db.observe_prs(&target, &thread, "epoch", &result).unwrap().is_none());
        result.error = None;
        assert!(db.observe_prs(&target, &thread, "epoch", &result).unwrap().unwrap().settled);
        let patch = ViewSetParams { target: target.clone(), thread_id: thread.clone(), settled: Some(false), ..Default::default() };
        db.set_views(&[patch]).unwrap();
        drop(db);
        let mut db = DraftStore::open(&path).unwrap();
        assert!(db.observe_prs(&target, &thread, "epoch", &result).unwrap().is_none());
        assert!(db.observe_prs(&target, &thread, "new-epoch", &result).unwrap().is_none());
        assert!(!db.view(&target, &thread).unwrap().settled);
        let mut another = result.prs[1].clone();
        another.number = 3;
        another.state = hird_protocol::PrState::Open;
        result.prs.push(another);
        assert!(db.observe_prs(&target, &thread, "new-epoch", &result).unwrap().is_none());
        result.prs[2].state = hird_protocol::PrState::Merged;
        assert!(db.observe_prs(&target, &thread, "new-epoch", &result).unwrap().unwrap().settled);
    }

    #[test]
    fn dialog_stages_are_volatile_scoped_and_release_budget_with_last_owner() {
        use std::sync::atomic::Ordering::Relaxed;
        let dir = tempfile::tempdir().unwrap();
        let mut db = DraftStore::open(&dir.path().join("drafts.sqlite")).unwrap();
        let scope = "device/dialog/target/dialog-one/4:file/";
        let id = db.blob_begin(&format!("{scope}attempt"), "file", None, 3, 64 * 1024 * 1024).unwrap();
        db.blob_append(&id, 0, b"abc").unwrap();
        let info = db.blob_end(&id).unwrap();
        assert_eq!(info.size, 3);
        assert!(db.blob(&id).unwrap().is_none());
        assert!(db.blobs(None).unwrap().is_empty());
        assert!(!db.blob_dir().exists(), "dialog stages never create a disk blob");
        assert!(db.take_dialog_stage(&id, "device/dialog/target/dialog-two/4:file/").is_none());
        let stage = db.take_dialog_stage(&id, scope).unwrap();
        assert_eq!(stage.bytes, b"abc");
        assert_eq!(db.dialog_budget.bytes.load(Relaxed), 3);
        assert!(db.take_dialog_stage(&id, scope).is_none());
        drop(stage);
        assert_eq!(db.dialog_budget.bytes.load(Relaxed), 0);
        let pending = db.blob_begin(&format!("{scope}pending"), "file", None, 9, 64 * 1024 * 1024).unwrap();
        db.dialog_stages.get_mut(&pending).unwrap().expires = std::time::Instant::now();
        db.expire_device_blobs(&HashSet::new()).unwrap();
        assert_eq!(db.dialog_budget.bytes.load(Relaxed), 0);
    }

    #[test]
    fn device_blob_sweep_expires_old_files_without_removing_desktop_or_active_uploads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drafts.db");
        let mut db = DraftStore::open(&path).unwrap();
        let mut blob = |key, age, complete| {
            let id = db.blob_begin(key, "example.txt", None, 1, 64).unwrap();
            db.blob_append(&id, 0, b"x").unwrap();
            if complete {
                db.blob_end(&id).unwrap();
            }
            db.conn.execute(
                "UPDATE draft_blobs SET created_at = ?1 WHERE blob_id = ?2",
                params![now_ms() - age, id],
            ).unwrap();
            let file = db.blob_file(&id, !complete);
            assert!(file.is_file());
            (id, file)
        };
        let old = DEVICE_BLOB_MAX_AGE_MS + 60_000;
        let (expired, expired_file) = blob("device/thread:a/b", old, true);
        let (partial, partial_file) = blob("device/thread:a/c", old, false);
        let (fresh, fresh_file) = blob("device/thread:a/d", DEVICE_BLOB_MAX_AGE_MS - 60_000, true);
        let (held, held_file) = blob("device/thread:a/e", old, true);
        let (desktop, desktop_file) = blob("thread:device/a", old, true);
        let (retry, retry_path) = blob("device/thread:a/retry", old, true);
        std::fs::remove_file(&retry_path).unwrap();
        // A directory in place of a blob makes remove_file fail on all hosts.
        std::fs::create_dir(&retry_path).unwrap();

        db.expire_device_blobs(&HashSet::from([held.clone()])).unwrap();
        assert!(db.blob(&expired).unwrap().is_none());
        assert!(!db.open_blobs.contains_key(&partial));
        assert!(!expired_file.exists() && !partial_file.exists());
        assert!(held_file.is_file());
        assert!(db.blob(&held).unwrap().is_some());
        drop(db);

        let mut db = DraftStore::open(&path).unwrap();
        assert!(db.blob(&held).unwrap().is_none());
        assert!(!held_file.exists());
        assert!(db.blob(&desktop).unwrap().is_some() && desktop_file.is_file());
        assert!(db.blob(&fresh).unwrap().is_some() && fresh_file.is_file());
        assert!(db.blob(&retry).unwrap().is_some());
        std::fs::remove_dir(&retry_path).unwrap();
        db.expire_device_blobs(&HashSet::new()).unwrap();
        assert!(db.blob(&retry).unwrap().is_none());
    }

    #[test]
    fn offline_modes_survive_restart_and_leave_only_uncertain_receipts_after_claim() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drafts.db");
        let target = TargetId::new("remote");
        let mut change: hird_protocol::ThreadSetModeParams = serde_json::from_value(serde_json::json!({
            "opId": "first", "threadId": "child", "sourceTarget": "local", "sourceInstance":"src",
            "sourceTitle":"Coordinator", "mode":{"id":"ask","displayName":"Ask"}, "allowInterrupt":false
        })).unwrap();
        let mut db = DraftStore::open(&path).unwrap();
        db.queue_mode(&target, &change).unwrap();
        change.op_id = OpId::new("newer");
        db.queue_mode(&target, &change).unwrap();
        drop(db);
        let mut db = DraftStore::open(&path).unwrap();
        assert!(db.claim_modes(&TargetId::new("other")).unwrap().is_empty());
        assert_eq!(db.claim_modes(&target).unwrap(), vec![change.clone()]);
        db.mark_all_uncertain().unwrap();
        assert!(db.claim_modes(&target).unwrap().is_empty());
        assert_eq!(db.operations().unwrap()[0].op_id, change.op_id);
    }
}
