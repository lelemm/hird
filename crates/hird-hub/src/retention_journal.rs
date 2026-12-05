//! Durable hub coordinator records for manual family retention. This database
//! is separate from the disposable thread index.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use hird_protocol::attach::HubThreadFamilyApplyParams;
use hird_protocol::{
    HousekeepingStatusResult, TargetId, ThreadFamilyForecastResult, ThreadFamilyStatus, ThreadId,
};

use crate::migrate::{self, MigrateError};

const MIGRATIONS: &[&str] = &[
    r"
  CREATE TABLE family_operations (
    cleanup_id TEXT PRIMARY KEY,
    accepting_op TEXT UNIQUE NOT NULL,
    plan TEXT NOT NULL,
    result TEXT NOT NULL
  );
  CREATE TABLE family_commands (
    op_id TEXT PRIMARY KEY,
    cleanup_id TEXT NOT NULL,
    target TEXT NOT NULL,
    method TEXT NOT NULL,
    input TEXT NOT NULL,
    outcome TEXT
  );
  CREATE INDEX family_commands_cleanup ON family_commands(cleanup_id);
",
    r"
  CREATE TABLE retention_views (
    connection TEXT NOT NULL,
    target TEXT NOT NULL,
    thread TEXT NOT NULL,
    owner TEXT,
    remote INTEGER NOT NULL CHECK (remote IN (0, 1)),
    detached INTEGER NOT NULL CHECK (detached IN (0, 1)),
    PRIMARY KEY (connection, target, thread)
  );
  CREATE INDEX retention_views_owner ON retention_views(target, thread, owner);
",
    "ALTER TABLE retention_views ADD COLUMN disconnected_at_ms INTEGER;",
];

pub(crate) const DISCONNECTED_VIEW_MS: i64 = 60 * 60 * 1000;

#[derive(Clone, Debug)]
pub(crate) struct StoredViewer {
    pub connection: String,
    pub target: TargetId,
    pub thread: ThreadId,
    pub owner: Option<String>,
    pub remote: bool,
    pub disconnected_at_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ArchiveOperation {
    pub(crate) request: HubThreadFamilyApplyParams,
    pub(crate) branches: Vec<ThreadFamilyForecastResult>,
    pub(crate) guard_headroom: bool,
    /// Targets that can still accept source outbox work for this Delete.
    #[serde(default)]
    pub(crate) gateways: Vec<TargetId>,
    #[serde(default)]
    pub(crate) orphan_selection: bool,
    #[serde(default)]
    pub(crate) windows_host_disk_unmeasured: Option<bool>,
}

impl ArchiveOperation {
    pub(crate) fn status(&self, stage: ThreadFamilyStatus) -> HousekeepingStatusResult {
        HousekeepingStatusResult {
            windows_host_disk_unmeasured: self.windows_host_disk_unmeasured,
            ..HousekeepingStatusResult::new(stage)
        }
    }
}

#[derive(Debug)]
pub(crate) enum Acceptance {
    Recorded(HousekeepingStatusResult),
    Started,
}

#[derive(Debug)]
pub(crate) struct RecordedCommand {
    pub(crate) op_id: String,
    pub(crate) method: String,
    pub(crate) target: TargetId,
    pub(crate) input: Value,
    pub(crate) outcome: Option<Value>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error(transparent)]
    Migrate(#[from] MigrateError),
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("The operation id belongs to another command.")]
    Conflict,
}

#[derive(Debug)]
pub(crate) struct RetentionJournal {
    db: Connection,
}

impl RetentionJournal {
    pub(crate) fn open(path: &Path) -> Result<Self, Error> {
        let db = migrate::open(path, "housekeeping", MIGRATIONS)?;
        Ok(Self { db })
    }

    /// A live view stays on disk even if neither peer gets to process the
    /// disconnect. Recovered live claims require their owner to reconcile them.
    pub(crate) fn recover_viewers(&self, now_ms: i64) -> Result<Vec<StoredViewer>, Error> {
        let transaction = self.db.unchecked_transaction()?;
        Self::mark_disconnected(&transaction, now_ms)?;
        transaction.execute(
            "DELETE FROM retention_views WHERE disconnected_at_ms <= ?1",
            [now_ms.saturating_sub(DISCONNECTED_VIEW_MS)],
        )?;
        let views = {
            let mut query = transaction
                .prepare("SELECT connection, target, thread, owner, remote, disconnected_at_ms FROM retention_views")?;
            query
                .query_map([], |row| {
                    Ok(StoredViewer {
                        connection: row.get(0)?,
                        target: TargetId::new(row.get::<_, String>(1)?),
                        thread: ThreadId::new(row.get::<_, String>(2)?),
                        owner: row.get(3)?,
                        remote: row.get(4)?,
                        disconnected_at_ms: row.get(5)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?
        };
        transaction.commit()?;
        Ok(views)
    }

    fn mark_disconnected(db: &Connection, now_ms: i64) -> Result<(), Error> {
        db.execute(
            "UPDATE retention_views SET detached = 1, disconnected_at_ms = ?1 WHERE disconnected_at_ms IS NULL",
            [now_ms],
        )?;
        Ok(())
    }

    pub(crate) fn close_view_connections(&self, now_ms: i64) -> Result<(), Error> {
        Self::mark_disconnected(&self.db, now_ms)
    }

    pub(crate) fn prune_expired_views(&self, now_ms: i64) -> Result<(), Error> {
        self.db.execute(
            "DELETE FROM retention_views WHERE disconnected_at_ms <= ?1",
            [now_ms.saturating_sub(DISCONNECTED_VIEW_MS)],
        )?;
        Ok(())
    }

    pub(crate) fn hold_view(&self, viewer: &StoredViewer) -> Result<(), Error> {
        let transaction = self.db.unchecked_transaction()?;
        // After a transfer an old local window may reconnect as remote. The
        // window-run identity, rather than the transport, owns the claim.
        transaction.execute(
            "DELETE FROM retention_views WHERE target = ?1 AND thread = ?2 AND owner = ?3 AND detached = 1",
            params![viewer.target.as_str(), viewer.thread.as_str(), viewer.owner],
        )?;
        transaction.execute(
            "INSERT INTO retention_views(connection, target, thread, owner, remote, detached)
             VALUES (?1, ?2, ?3, ?4, ?5, 0)
             ON CONFLICT(connection, target, thread) DO UPDATE SET detached = 0, disconnected_at_ms = NULL",
            params![
                viewer.connection,
                viewer.target.as_str(),
                viewer.thread.as_str(),
                viewer.owner,
                viewer.remote
            ],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub(crate) fn release_view(&self, viewer: &StoredViewer) -> Result<(), Error> {
        self.db.execute(
            "DELETE FROM retention_views WHERE target = ?1 AND thread = ?2
             AND (connection = ?3 OR (owner = ?4 AND detached = 1))",
            params![
                viewer.target.as_str(),
                viewer.thread.as_str(),
                viewer.connection,
                viewer.owner
            ],
        )?;
        Ok(())
    }

    pub(crate) fn detach_viewer(
        &self,
        connection: &str,
        disconnected_at_ms: i64,
    ) -> Result<(), Error> {
        let transaction = self.db.unchecked_transaction()?;
        // A replacement connection may have restored the view while the old
        // socket still looked live. Its durable claim then covers this key.
        transaction.execute(
            "DELETE FROM retention_views AS old WHERE old.connection = ?1 AND EXISTS
             (SELECT 1 FROM retention_views AS other
              WHERE other.connection <> old.connection AND other.target = old.target
                AND other.thread = old.thread AND other.owner = old.owner AND other.detached = 0)",
            [connection],
        )?;
        transaction.execute(
            "UPDATE retention_views SET detached = 1, disconnected_at_ms = ?2 WHERE connection = ?1 AND detached = 0",
            params![connection, disconnected_at_ms],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub(crate) fn accept(&self, operation: &ArchiveOperation) -> Result<Acceptance, Error> {
        let request = &operation.request;
        if let Some(result) = self.replay_acceptance(request)? {
            return Ok(Acceptance::Recorded(result));
        }
        let status = operation.status(ThreadFamilyStatus::Running);
        self.db.execute(
            "INSERT INTO family_operations(cleanup_id, accepting_op, plan, result) VALUES (?1, ?2, ?3, ?4)",
            params![request.cleanup_id, request.op_id.as_str(), serde_json::to_string(operation)?, serde_json::to_string(&status)?],
        )?;
        Ok(Acceptance::Started)
    }

    pub(crate) fn replay_acceptance(
        &self,
        request: &HubThreadFamilyApplyParams,
    ) -> Result<Option<HousekeepingStatusResult>, Error> {
        if let Some((json, result)) = self.db.query_row(
            "SELECT plan, result FROM family_operations WHERE cleanup_id = ?1 OR accepting_op = ?2",
            params![request.cleanup_id, request.op_id.as_str()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        ).optional()? {
            let previous: ArchiveOperation = serde_json::from_str(&json)?;
            if previous.request != *request { return Err(Error::Conflict); }
            return Ok(Some(serde_json::from_str(&result)?));
        }
        Ok(None)
    }

    pub(crate) fn status(
        &self,
        cleanup_id: &str,
    ) -> Result<Option<HousekeepingStatusResult>, Error> {
        let result: Option<String> = self
            .db
            .query_row(
                "SELECT result FROM family_operations WHERE cleanup_id = ?1",
                [cleanup_id],
                |row| row.get(0),
            )
            .optional()?;
        result
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(Error::from)
    }

    pub(crate) fn operation(&self, cleanup_id: &str) -> Result<Option<ArchiveOperation>, Error> {
        let json: Option<String> = self
            .db
            .query_row(
                "SELECT plan FROM family_operations WHERE cleanup_id = ?1",
                [cleanup_id],
                |row| row.get(0),
            )
            .optional()?;
        json.as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(Error::from)
    }

    pub(crate) fn update(
        &self,
        cleanup_id: &str,
        status: &HousekeepingStatusResult,
    ) -> Result<(), Error> {
        self.db.execute(
            "UPDATE family_operations SET result = ?2 WHERE cleanup_id = ?1",
            params![cleanup_id, serde_json::to_string(status)?],
        )?;
        Ok(())
    }

    pub(crate) fn before_command(
        &self,
        id: &str,
        target: &TargetId,
        method: &str,
        input: &Value,
    ) -> Result<(), Error> {
        let op_id = input
            .get("opId")
            .and_then(Value::as_str)
            .ok_or(Error::Conflict)?;
        let encoded = serde_json::to_string(input)?;
        let changed = self.db.execute(
            "INSERT INTO family_commands(op_id, cleanup_id, target, method, input) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(op_id) DO NOTHING",
            params![op_id, id, target.as_str(), method, encoded],
        )?;
        if changed == 0 && (method != hird_protocol::methods::names::THREAD_FAMILY_COMMIT_DELETE
            || !self.db.query_row(
                "SELECT EXISTS (SELECT 1 FROM family_commands
                 WHERE op_id = ?1 AND cleanup_id = ?2 AND target = ?3 AND method = ?4 AND input = ?5)",
                params![op_id, id, target.as_str(), method, encoded],
                |row| row.get::<_, bool>(0),
            )?)
        {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    pub(crate) fn after_command(&self, op_id: &str, outcome: &Value) -> Result<(), Error> {
        self.db.execute(
            "UPDATE family_commands SET outcome = ?2 WHERE op_id = ?1",
            params![op_id, serde_json::to_string(outcome)?],
        )?;
        Ok(())
    }

    pub(crate) fn commands(&self, cleanup: &str) -> Result<Vec<RecordedCommand>, Error> {
        let mut query = self.db.prepare(
            "SELECT op_id, method, target, input, outcome FROM family_commands WHERE cleanup_id = ?1 ORDER BY rowid",
        )?;
        let rows = query.query_map([cleanup], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })?;
        rows.map(|row| {
            let (op_id, method, target, input, outcome) = row?;
            Ok(RecordedCommand {
                op_id,
                method,
                target: TargetId::new(target),
                input: serde_json::from_str(&input)?,
                outcome: outcome.as_deref().map(serde_json::from_str).transpose()?,
            })
        })
        .collect()
    }

    /// A stopped hub never resumes a command by replay. Unsettled scopes are
    /// held until status and native read-back can account for their outcome.
    pub(crate) fn interrupted(&self) -> Result<Vec<ArchiveOperation>, Error> {
        let mut query = self
            .db
            .prepare("SELECT plan, result FROM family_operations")?;
        let pairs = query.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut pending = Vec::new();
        for pair in pairs {
            let (plan, result) = pair?;
            let result: HousekeepingStatusResult = serde_json::from_str(&result)?;
            if matches!(
                result.status,
                ThreadFamilyStatus::Running | ThreadFamilyStatus::NeedsReconciliation
            ) {
                pending.push(serde_json::from_str(&plan)?);
            }
        }
        Ok(pending)
    }

    pub(crate) fn latest_report(
        &self,
    ) -> Result<Option<hird_protocol::attach::HubThreadFamilyUpdate>, Error> {
        let record = self
            .db
            .query_row(
                "SELECT plan, result FROM family_operations ORDER BY rowid DESC LIMIT 1",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        let Some((plan, result)) = record else {
            return Ok(None);
        };
        let plan: ArchiveOperation = serde_json::from_str(&plan)?;
        Ok(Some(hird_protocol::attach::HubThreadFamilyUpdate {
            cleanup_id: plan.request.cleanup_id,
            result: serde_json::from_str(&result)?,
            members: plan.branches.into_iter().flat_map(|b| b.members).collect(),
        }))
    }
}

#[cfg(test)]
mod viewer_tests {
    use super::*;

    #[test]
    fn a_disconnected_claim_keeps_its_original_deadline_through_restart_and_copy() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("housekeeping.sqlite");
        let receiver = dir.path().join("transfer.sqlite");
        let peer = |connection: &str| StoredViewer {
            connection: connection.into(),
            target: TargetId::new("pc"),
            thread: ThreadId::new("root"),
            owner: Some(connection.into()),
            remote: true,
            disconnected_at_ms: None,
        };
        let began = 200_000;
        let store = RetentionJournal::open(&file).unwrap();
        store.hold_view(&peer("disconnected")).unwrap();
        store.hold_view(&peer("live-at-cut")).unwrap();
        store.detach_viewer("disconnected", began).unwrap();
        drop(store);
        std::fs::copy(&file, &receiver).unwrap();
        let halfway = began + DISCONNECTED_VIEW_MS / 2;
        let store = RetentionJournal::open(&receiver).unwrap();
        let recovered = store.recover_viewers(halfway).unwrap();
        assert_eq!(recovered.len(), 2);
        assert_eq!(
            recovered
                .iter()
                .find(|view| view.connection == "disconnected")
                .unwrap()
                .disconnected_at_ms,
            Some(began)
        );
        assert_eq!(
            recovered
                .iter()
                .find(|view| view.connection == "live-at-cut")
                .unwrap()
                .disconnected_at_ms,
            Some(halfway)
        );
        drop(store);
        let store = RetentionJournal::open(&receiver).unwrap();
        assert_eq!(
            store
                .recover_viewers(began + DISCONNECTED_VIEW_MS - 1)
                .unwrap()
                .len(),
            2
        );
        let remaining = store.recover_viewers(began + DISCONNECTED_VIEW_MS).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].connection, "live-at-cut");

        // A same-owner reconnect resets that viewer's deadline.
        store.hold_view(&peer("live-at-cut")).unwrap();
        assert_eq!(
            store
                .recover_viewers(halfway + DISCONNECTED_VIEW_MS)
                .unwrap()[0]
                .disconnected_at_ms,
            Some(halfway + DISCONNECTED_VIEW_MS)
        );
    }
}
