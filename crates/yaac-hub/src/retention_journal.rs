//! Durable hub coordinator records for manual family retention. This database
//! is separate from the disposable thread index.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use yaac_protocol::attach::HubThreadFamilyApplyParams;
use yaac_protocol::{
    HousekeepingStatusResult, TargetId, ThreadFamilyForecastResult, ThreadFamilyStatus,
};

use crate::migrate::{self, MigrateError};

const MIGRATIONS: &[&str] = &[r"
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
"];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ArchiveOperation {
    pub(crate) request: HubThreadFamilyApplyParams,
    pub(crate) branches: Vec<ThreadFamilyForecastResult>,
    pub(crate) guard_headroom: bool,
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
        self.db.execute(
            "INSERT INTO family_commands(op_id, cleanup_id, target, method, input) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![op_id, id, target.as_str(), method, serde_json::to_string(input)?],
        )?;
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
    ) -> Result<Option<yaac_protocol::attach::HubThreadFamilyUpdate>, Error> {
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
        Ok(Some(yaac_protocol::attach::HubThreadFamilyUpdate {
            cleanup_id: plan.request.cleanup_id,
            result: serde_json::from_str(&result)?,
            members: plan.branches.into_iter().flat_map(|b| b.members).collect(),
        }))
    }
}
