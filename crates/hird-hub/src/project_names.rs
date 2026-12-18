//! One name per project (cross-machine-projects). Registrations on different targets that share
//! a P481 repository identity (`ProjectIconRepoIdentity::Known`, an `icon_key` starting with
//! `repo:` in the icon library's bindings) are one project and carry one name.
//!
//! The project's name is kept beside the icon bindings, in the same SQLite file:
//! `project_names` holds the current name per identity, `project_name_renames` the
//! `project/rename` requests the hub owes (each with its own operation id, sent once),
//! `project_name_notices` what the user must be told. A submodule of `project_icons` so that it
//! reads the bindings directly: one binding of registrations to identities, not two.
use rusqlite::{OptionalExtension, Transaction, params};
use hird_protocol::attach::project_icons::{ProjectIconBinding, ProjectRegistrationKey};
use hird_protocol::{OpId, Project, ProjectId, TargetId};

use super::{Store, err, now_ms};

pub(super) const SCHEMA: &str = "
  CREATE TABLE IF NOT EXISTS project_name_state(id INTEGER PRIMARY KEY CHECK(id=1), migrated INTEGER NOT NULL);
  CREATE TABLE IF NOT EXISTS project_names(key TEXT PRIMARY KEY, name TEXT NOT NULL, renamed_ms INTEGER, by_target TEXT, by_project TEXT);
  CREATE TABLE IF NOT EXISTS project_name_renames(op_id TEXT PRIMARY KEY, target TEXT NOT NULL, project_id TEXT NOT NULL,
    key TEXT NOT NULL, name TEXT NOT NULL, state TEXT NOT NULL, created_ms INTEGER NOT NULL);
  CREATE TABLE IF NOT EXISTS project_name_notices(id INTEGER PRIMARY KEY AUTOINCREMENT, notice TEXT NOT NULL,
    created_ms INTEGER NOT NULL, delivered INTEGER NOT NULL DEFAULT 0);";

/// States of an owed rename. `queued`: not sent yet (its target was away); `sent`: written to the
/// connection; `done`: answered, waiting to be seen in the target's list; `uncertain`: the
/// connection or the hub stopped before the answer — shown, never sent again (invariant 10).
const QUEUED: &str = "queued";
const SENT: &str = "sent";
const DONE: &str = "done";
const UNCERTAIN: &str = "uncertain";

/// A `project/rename` the hub sends to make a registration carry the project's name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NameRename {
    pub op_id: OpId,
    pub target: TargetId,
    pub project_id: ProjectId,
    pub name: String,
}

/// Something about project names the user is told once (a window-wide notice).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(crate) enum NameNotice {
    /// Two registrations were renamed while apart: `winner` (renamed on `winner_target`, the
    /// later rename) replaced `replaced` (renamed on `replaced_target`).
    Replaced { winner: String, winner_target: TargetId, replaced: String, replaced_target: TargetId },
    /// The connection or the hub stopped before `target` answered a rename to `name`.
    Uncertain { name: String, target: TargetId },
    /// `target` refused a rename to `name`.
    Failed { name: String, target: TargetId, error: String },
}

impl NameNotice {
    /// The sentence shown, with target ids turned into names by `machine`.
    pub(crate) fn text(&self, machine: impl Fn(&TargetId) -> String) -> String {
        match self {
            Self::Replaced { winner, winner_target, replaced, replaced_target } => format!(
                "Project renamed to \u{201c}{winner}\u{201d} on {}. It replaced \u{201c}{replaced}\u{201d}, an earlier rename on {}; every machine now uses \u{201c}{winner}\u{201d}.",
                machine(winner_target), machine(replaced_target)),
            Self::Uncertain { name, target } => format!(
                "It is not known whether the project on {} was renamed to \u{201c}{name}\u{201d}: the connection dropped before it answered. It was not sent again.",
                machine(target)),
            Self::Failed { name, target, error } => format!(
                "The project on {} could not be renamed to \u{201c}{name}\u{201d}: {error}", machine(target)),
        }
    }
}

struct Current { name: String, renamed_ms: Option<i64> }

struct Owed { op_id: String, name: String, state: String }

fn stamp(p: &Project) -> Option<i64> {
    p.renamed_at.as_ref().and_then(|t| chrono::DateTime::parse_from_rfc3339(t.as_str()).ok()).map(|t| t.timestamp_millis())
}

fn is_project(b: &ProjectIconBinding) -> bool { b.icon_key.starts_with("repo:") && b.project.is_some() }

fn fresh_op() -> String { crate::settings::new_id("pn_") }

fn current(tx: &Transaction<'_>, key: &str) -> Result<Option<Current>, String> {
    tx.query_row("SELECT name,renamed_ms FROM project_names WHERE key=?1", [key], |r| Ok(Current { name: r.get(0)?, renamed_ms: r.get(1)? }))
        .optional().map_err(err)
}

fn set_current(tx: &Transaction<'_>, key: &str, name: &str, renamed_ms: Option<i64>, by: &ProjectRegistrationKey) -> Result<(), String> {
    tx.execute("INSERT OR REPLACE INTO project_names VALUES(?1,?2,?3,?4,?5)",
        params![key, name, renamed_ms, by.target.as_str(), by.project_id.as_str()]).map_err(err)?;
    Ok(())
}

fn owed(tx: &Transaction<'_>, r: &ProjectRegistrationKey) -> Result<Vec<Owed>, String> {
    let mut q = tx.prepare("SELECT op_id,name,state FROM project_name_renames WHERE target=?1 AND project_id=?2").map_err(err)?;
    q.query_map([r.target.as_str(), r.project_id.as_str()], |row| Ok(Owed { op_id: row.get(0)?, name: row.get(1)?, state: row.get(2)? }))
        .map_err(err)?.collect::<Result<_, _>>().map_err(err)
}

fn forget(tx: &Transaction<'_>, op_id: &str) -> Result<(), String> {
    tx.execute("DELETE FROM project_name_renames WHERE op_id=?1", [op_id]).map_err(err)?;
    Ok(())
}

/// Owe `r` a rename to `name`, replacing whatever not yet sent it was owed. A rename already
/// on the wire stays: its answer, and the list after it, are still to be seen.
fn owe(tx: &Transaction<'_>, r: &ProjectRegistrationKey, key: &str, name: &str) -> Result<(), String> {
    let mut pending = false;
    for o in owed(tx, r)? {
        if o.state == SENT || o.state == DONE { pending |= o.name == name; continue; }
        if o.state == QUEUED && o.name == name { pending = true; continue; }
        forget(tx, &o.op_id)?;
    }
    if !pending {
        tx.execute("INSERT INTO project_name_renames VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![fresh_op(), r.target.as_str(), r.project_id.as_str(), key, name, QUEUED, now_ms()]).map_err(err)?;
    }
    Ok(())
}

fn notice(tx: &Transaction<'_>, n: &NameNotice) -> Result<(), String> {
    tx.execute("INSERT INTO project_name_notices(notice,created_ms) VALUES(?1,?2)",
        params![serde_json::to_string(n).map_err(err)?, now_ms()]).map_err(err)?;
    Ok(())
}

impl Store {
    pub(super) fn open_names(&mut self) -> Result<(), String> {
        self.conn.execute_batch(&format!("BEGIN IMMEDIATE; {SCHEMA} COMMIT;")).map_err(err)?;
        // A rename on the wire when the hub stopped may or may not have happened.
        let tx = self.conn.transaction().map_err(err)?;
        let sent: Vec<(String, String, String)> = {
            let mut q = tx.prepare("SELECT op_id,target,name FROM project_name_renames WHERE state=?1").map_err(err)?;
            q.query_map([SENT], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?.collect::<Result<_, _>>().map_err(err)?
        };
        for (op, target, name) in sent {
            tx.execute("UPDATE project_name_renames SET state=?1 WHERE op_id=?2", [UNCERTAIN, op.as_str()]).map_err(err)?;
            notice(&tx, &NameNotice::Uncertain { name, target: TargetId::new(target) })?;
        }
        tx.commit().map_err(err)
    }

    fn names_migrated(&self) -> Result<bool, String> {
        self.conn.query_row("SELECT EXISTS(SELECT 1 FROM project_name_state WHERE migrated=1)", [], |r| r.get(0)).map_err(err)
    }

    /// The one-off migration: each identity takes the name of its earliest registration
    /// (`createdAt`, then target id, then project id) and every other registration of it is
    /// owed a rename. Runs once, on the registrations the hub knows (offline targets from the
    /// durable catalog); afterwards nothing picks "the oldest" again.
    pub(crate) fn migrate_names(&mut self) -> Result<(), String> {
        if self.names_migrated()? { return Ok(()); }
        let mut members: Vec<&ProjectIconBinding> = self.data.bindings.iter().filter(|b| is_project(b)).collect();
        members.sort_by(|a, b| {
            let (pa, pb) = (a.project.as_ref().unwrap(), b.project.as_ref().unwrap());
            pa.created_at.as_str().cmp(pb.created_at.as_str())
                .then_with(|| a.registration.target.as_str().cmp(b.registration.target.as_str()))
                .then_with(|| a.registration.project_id.as_str().cmp(b.registration.project_id.as_str()))
        });
        let tx = self.conn.transaction().map_err(err)?;
        for b in &members {
            let p = b.project.as_ref().unwrap();
            match current(&tx, &b.icon_key)? {
                None => set_current(&tx, &b.icon_key, &p.name, None, &b.registration)?,
                Some(c) if c.name != p.name => owe(&tx, &b.registration, &b.icon_key, &c.name)?,
                Some(_) => {}
            }
        }
        tx.execute("INSERT OR REPLACE INTO project_name_state VALUES(1,1)", []).map_err(err)?;
        tx.commit().map_err(err)
    }

    /// After a target's list was reconciled: renames to fan out, renames to undo, joiners to
    /// rename, and owed renames that are now done. `before`: that target's bindings before.
    pub(super) fn names_after_reconcile(&mut self, target: &TargetId, before: &[ProjectIconBinding]) -> Result<(), String> {
        if !self.names_migrated()? { return Ok(()); }
        let now = i64::try_from(now_ms()).unwrap_or(i64::MAX);
        let bindings = self.data.bindings.clone();
        let tx = self.conn.transaction().map_err(err)?;
        // Owed renames of registrations that left the identity, or the target, are void.
        let stale: Vec<(String, String, String)> = {
            let mut q = tx.prepare("SELECT op_id,project_id,key FROM project_name_renames WHERE target=?1").map_err(err)?;
            q.query_map([target.as_str()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?.collect::<Result<_, _>>().map_err(err)?
        };
        for (op, project, key) in stale {
            if !bindings.iter().any(|b| &b.registration.target == target && b.registration.project_id.as_str() == project && b.icon_key == key) {
                forget(&tx, &op)?;
            }
        }
        for b in bindings.iter().filter(|b| &b.registration.target == target && is_project(b)) {
            let p = b.project.as_ref().unwrap();
            let key = b.icon_key.as_str();
            let Some(c) = current(&tx, key)? else {
                // The first registration of a new identity names the project.
                set_current(&tx, key, &p.name, stamp(p), &b.registration)?;
                continue;
            };
            let prev = before.iter().find(|x| x.registration == b.registration);
            let mine = owed(&tx, &b.registration)?;
            // One of the hub's own renames arrived.
            if mine.iter().any(|o| o.name == p.name && o.state != QUEUED) {
                for o in mine.iter().filter(|o| o.name == p.name) { forget(&tx, &o.op_id)?; }
                if p.name != c.name { owe(&tx, &b.registration, key, &c.name)?; }
                continue;
            }
            if p.name == c.name {
                for o in mine.iter().filter(|o| o.state != SENT) { forget(&tx, &o.op_id)?; }
                continue;
            }
            // Created later, or joined on Change Folder: it takes the project's name.
            if prev.is_none_or(|x| x.icon_key != b.icon_key) {
                owe(&tx, &b.registration, key, &c.name)?;
                continue;
            }
            // Unchanged here: a rename it is owed is still on its way (or was uncertain).
            if prev.is_some_and(|x| x.project_name == p.name) { continue; }
            // Renamed on this target.
            let at = stamp(p).unwrap_or(now);
            // A target that already had the project's current name renamed it after that name,
            // whatever its clock says: it wins. Timestamps only settle renames made apart, from
            // a target that had not caught up — clocks of different machines are not compared
            // otherwise.
            let caught_up = prev.is_some_and(|x| x.project_name == c.name);
            if caught_up || c.renamed_ms.is_none_or(|c_at| at >= c_at) {
                // Keep the stamp monotonic, so a slow clock here cannot let an older rename
                // made apart elsewhere win later.
                let at = c.renamed_ms.map_or(at, |c_at| at.max(c_at));
                if !caught_up && c.renamed_ms.is_some() {
                    let by: Option<String> = tx.query_row("SELECT by_target FROM project_names WHERE key=?1", [key], |r| r.get(0)).map_err(err)?;
                    notice(&tx, &NameNotice::Replaced { winner: p.name.clone(), winner_target: target.clone(),
                        replaced: c.name, replaced_target: TargetId::new(by.unwrap_or_default()) })?;
                }
                set_current(&tx, key, &p.name, Some(at), &b.registration)?;
                for o in &mine { if o.state != SENT { forget(&tx, &o.op_id)?; } }
                for other in bindings.iter().filter(|o| o.icon_key == b.icon_key && o.registration != b.registration && o.project.is_some()) {
                    if other.project_name != p.name { owe(&tx, &other.registration, key, &p.name)?; }
                    else { for o in owed(&tx, &other.registration)? { if o.state != SENT { forget(&tx, &o.op_id)?; } } }
                }
            } else {
                // An earlier rename, seen late: the project's later name wins here too.
                notice(&tx, &NameNotice::Replaced { winner: c.name.clone(), winner_target: tx.query_row(
                    "SELECT by_target FROM project_names WHERE key=?1", [key], |r| r.get::<_, Option<String>>(0)).map_err(err)?
                    .map(TargetId::new).unwrap_or_else(|| target.clone()),
                    replaced: p.name.clone(), replaced_target: target.clone() })?;
                owe(&tx, &b.registration, key, &c.name)?;
            }
        }
        // A name nothing carries any more is forgotten with its last registration.
        let keys: Vec<String> = {
            let mut q = tx.prepare("SELECT key FROM project_names").map_err(err)?;
            q.query_map([], |r| r.get(0)).map_err(err)?.collect::<Result<_, _>>().map_err(err)?
        };
        for key in keys.iter().filter(|k| !bindings.iter().any(|b| is_project(b) && &b.icon_key == *k)) {
            tx.execute("DELETE FROM project_names WHERE key=?1", [key]).map_err(err)?;
        }
        tx.commit().map_err(err)
    }

    /// The renames owed to `ready` targets, marked sent (durably, before they are written to
    /// the connection, so that a crash leaves them uncertain rather than sent twice).
    pub(crate) fn take_renames(&mut self, ready: &[TargetId]) -> Result<Vec<NameRename>, String> {
        let tx = self.conn.transaction().map_err(err)?;
        let mut out = Vec::new();
        for target in ready {
            let rows: Vec<(String, String, String)> = {
                let mut q = tx.prepare("SELECT op_id,project_id,name FROM project_name_renames WHERE target=?1 AND state=?2 ORDER BY created_ms,op_id").map_err(err)?;
                q.query_map([target.as_str(), QUEUED], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?.collect::<Result<_, _>>().map_err(err)?
            };
            for (op, project, name) in rows {
                tx.execute("UPDATE project_name_renames SET state=?1 WHERE op_id=?2", [SENT, op.as_str()]).map_err(err)?;
                out.push(NameRename { op_id: OpId::new(op), target: target.clone(), project_id: ProjectId::new(project), name });
            }
        }
        tx.commit().map_err(err)?;
        Ok(out)
    }

    /// Renames that were taken but could not be written (the target went away first): owed again.
    pub(crate) fn renames_unsent(&mut self, ops: &[OpId]) -> Result<(), String> {
        for op in ops {
            self.conn.execute("UPDATE project_name_renames SET state=?1 WHERE op_id=?2 AND state=?3", [QUEUED, op.as_str(), SENT]).map_err(err)?;
        }
        Ok(())
    }

    /// The target answered a rename.
    pub(crate) fn rename_answered(&mut self, op: &OpId, outcome: Result<(), String>) -> Result<(), String> {
        let tx = self.conn.transaction().map_err(err)?;
        let row: Option<(String, String)> = tx.query_row("SELECT target,name FROM project_name_renames WHERE op_id=?1", [op.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(err)?;
        if let Some((target, name)) = row {
            match outcome {
                Ok(()) => { tx.execute("UPDATE project_name_renames SET state=?1 WHERE op_id=?2", [DONE, op.as_str()]).map_err(err)?; }
                Err(error) => { forget(&tx, op.as_str())?; notice(&tx, &NameNotice::Failed { name, target: TargetId::new(target), error })?; }
            }
        }
        tx.commit().map_err(err)
    }

    /// The connection dropped before these renames were answered: shown, never sent again.
    pub(crate) fn renames_uncertain(&mut self, ops: &[OpId]) -> Result<(), String> {
        let tx = self.conn.transaction().map_err(err)?;
        for op in ops {
            let row: Option<(String, String)> = tx.query_row("SELECT target,name FROM project_name_renames WHERE op_id=?1 AND state=?2",
                [op.as_str(), SENT], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(err)?;
            if let Some((target, name)) = row {
                tx.execute("UPDATE project_name_renames SET state=?1 WHERE op_id=?2", [UNCERTAIN, op.as_str()]).map_err(err)?;
                notice(&tx, &NameNotice::Uncertain { name, target: TargetId::new(target) })?;
            }
        }
        tx.commit().map_err(err)
    }

    /// Notices no window has shown yet, each handed out once until it is shown or given back.
    pub(crate) fn name_notices(&mut self) -> Result<Vec<(i64, NameNotice)>, String> {
        let rows: Vec<(i64, String)> = {
            let mut q = self.conn.prepare("SELECT id,notice FROM project_name_notices WHERE delivered=0 ORDER BY id").map_err(err)?;
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<Result<_, _>>().map_err(err)?
        };
        let out: Vec<(i64, NameNotice)> = rows.into_iter().filter(|(id, _)| !self.notice_claims.contains(id))
            .filter_map(|(id, n)| serde_json::from_str(&n).ok().map(|n| (id, n))).collect();
        self.notice_claims.extend(out.iter().map(|(id, _)| *id));
        Ok(out)
    }

    /// Notices handed out that no window could show: handed out again later.
    pub(crate) fn name_notices_unclaimed(&mut self, ids: &[i64]) {
        for id in ids { self.notice_claims.remove(id); }
    }

    /// Notices a window showed; kept for a while as a record, then dropped.
    pub(crate) fn name_notices_shown(&mut self, ids: &[i64]) -> Result<(), String> {
        for id in ids {
            self.conn.execute("UPDATE project_name_notices SET delivered=1 WHERE id=?1", [id]).map_err(err)?;
            self.notice_claims.remove(id);
        }
        self.conn.execute("DELETE FROM project_name_notices WHERE delivered=1 AND created_ms<?1",
            [now_ms().saturating_sub(super::RECEIPT_RETENTION_MS)]).map_err(err)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::{ProjectIconRepoIdentity, TargetPath, Timestamp};

    fn project(id: &str, name: &str, origin: Option<&str>, created: &str) -> Project {
        Project { id: ProjectId::new(id), name: name.into(), folder: TargetPath::new("/demo"), repo: None, cross_target_key: None,
            icon_repo_identity: Some(origin.map(|o| ProjectIconRepoIdentity::Known { origin: o.into(), relative_folder: ".".into() })
                .unwrap_or(ProjectIconRepoIdentity::Absent)),
            created_at: Timestamp::new(created), renamed_at: None, discovery: None, folder_missing: Some(false), default_tier: None }
    }
    fn renamed(mut p: Project, name: &str, at: &str) -> Project { p.name = name.into(); p.renamed_at = Some(Timestamp::new(at)); p }
    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("icons.sqlite")).unwrap();
        (dir, s)
    }
    fn names(r: &[NameRename]) -> Vec<(String, String, String)> {
        let mut v: Vec<_> = r.iter().map(|r| (r.target.to_string(), r.project_id.to_string(), r.name.clone())).collect();
        v.sort(); v
    }
    fn t(s: &str) -> TargetId { TargetId::new(s) }
    fn apply(s: &mut Store, target: &TargetId, mut list: Vec<Project>, renames: &[NameRename]) -> Vec<Project> {
        for r in renames.iter().filter(|r| &r.target == target) {
            if let Some(p) = list.iter_mut().find(|p| p.id == r.project_id) { p.name = r.name.clone(); p.renamed_at = Some(Timestamp::new("2026-12-17T12:00:00Z")); }
            s.rename_answered(&r.op_id, Ok(())).unwrap();
        }
        s.reconcile(target, &list).unwrap();
        list
    }

    #[test]
    fn migration_takes_the_earliest_registrations_name() {
        let (_d, mut s) = store();
        let (a, b, c) = (t("a"), t("b"), t("c"));
        s.reconcile(&a, &[project("p1", "api", Some("o"), "2026-03-01T00:00:00Z"), project("u", "alone", None, "2026-01-01T00:00:00Z")]).unwrap();
        s.reconcile(&b, &[project("p2", "API server", Some("o"), "2026-01-01T00:00:00Z"), project("u", "other", None, "2026-01-01T00:00:00Z")]).unwrap();
        // A tie on createdAt: the target id decides.
        s.reconcile(&c, &[project("p3", "backend", Some("o"), "2026-01-01T00:00:00Z")]).unwrap();
        s.migrate_names().unwrap();
        let sent = s.take_renames(&[a.clone(), b.clone(), c.clone()]).unwrap();
        assert_eq!(names(&sent), vec![("a".into(), "p1".into(), "API server".into()), ("c".into(), "p3".into(), "API server".into())]);
        assert_ne!(sent[0].op_id, sent[1].op_id, "each rename has its own operation id");
        // Run once: a second call (another start) owes nothing more.
        s.migrate_names().unwrap();
        assert!(s.take_renames(&[a, b, c]).unwrap().is_empty());
    }

    #[test]
    fn migration_is_durable_and_an_offline_target_is_renamed_when_it_reconnects() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("icons.sqlite");
        let (a, b) = (t("a"), t("b"));
        let mut s = Store::open(&path).unwrap();
        s.reconcile(&a, &[project("p1", "new", Some("o"), "2026-02-01T00:00:00Z")]).unwrap();
        s.reconcile(&b, &[project("p2", "old", Some("o"), "2026-01-01T00:00:00Z")]).unwrap();
        s.migrate_names().unwrap();
        // Only b is connected: a is owed its rename until it is back.
        assert!(s.take_renames(&[b.clone()]).unwrap().is_empty());
        drop(s);
        let mut s = Store::open(&path).unwrap();
        s.migrate_names().unwrap();
        let sent = s.take_renames(&[a.clone()]).unwrap();
        assert_eq!(names(&sent), vec![("a".into(), "p1".into(), "old".into())]);
        apply(&mut s, &a, vec![project("p1", "new", Some("o"), "2026-02-01T00:00:00Z")], &sent);
        assert!(s.take_renames(&[a, b]).unwrap().is_empty());
    }

    #[test]
    fn a_rename_fans_out_and_an_offline_target_gets_it_on_reconnect() {
        let (_d, mut s) = store();
        let (a, b, c) = (t("a"), t("b"), t("c"));
        s.migrate_names().unwrap();
        let pa = project("p1", "api", Some("o"), "2026-01-01T00:00:00Z");
        s.reconcile(&a, std::slice::from_ref(&pa)).unwrap();
        s.reconcile(&b, &[project("p2", "api", Some("o"), "2026-02-01T00:00:00Z")]).unwrap();
        s.reconcile(&c, &[project("p3", "api", Some("o"), "2026-02-01T00:00:00Z")]).unwrap();
        assert!(s.take_renames(&[a.clone(), b.clone(), c.clone()]).unwrap().is_empty());
        s.reconcile(&a, &[renamed(pa, "Gateway", "2026-12-17T10:00:00Z")]).unwrap();
        // c is offline.
        let sent = s.take_renames(&[a.clone(), b.clone()]).unwrap();
        assert_eq!(names(&sent), vec![("b".into(), "p2".into(), "Gateway".into())]);
        apply(&mut s, &b, vec![project("p2", "api", Some("o"), "2026-02-01T00:00:00Z")], &sent);
        // The hub's own rename arriving is not a new rename: nothing else is owed.
        assert!(s.take_renames(&[a.clone(), b.clone()]).unwrap().is_empty());
        let sent = s.take_renames(&[c.clone()]).unwrap();
        assert_eq!(names(&sent), vec![("c".into(), "p3".into(), "Gateway".into())]);
    }

    #[test]
    fn a_registration_created_later_takes_the_projects_name() {
        let (_d, mut s) = store();
        let (a, b) = (t("a"), t("b"));
        s.migrate_names().unwrap();
        s.reconcile(&a, &[project("p1", "api", Some("o"), "2026-05-01T00:00:00Z")]).unwrap();
        // Older createdAt, but created on b after the migration: it joins, so it is renamed.
        s.reconcile(&b, &[project("p2", "repo", Some("o"), "2026-01-01T00:00:00Z")]).unwrap();
        assert_eq!(names(&s.take_renames(&[a, b.clone()]).unwrap()), vec![("b".into(), "p2".into(), "api".into())]);
        // Change Folder into the identity: it joins too.
        s.reconcile(&b, &[project("p2", "api", Some("o"), "2026-01-01T00:00:00Z"), project("p9", "x", None, "2026-01-01T00:00:00Z")]).unwrap();
        s.reconcile(&b, &[project("p2", "api", Some("o"), "2026-01-01T00:00:00Z"), project("p9", "x", Some("o"), "2026-01-01T00:00:00Z")]).unwrap();
        let sent = s.take_renames(&[b]).unwrap();
        assert!(names(&sent).contains(&("b".into(), "p9".into(), "api".into())), "{sent:?}");
    }

    #[test]
    fn renames_made_apart_the_later_wins_and_the_user_is_told() {
        let (_d, mut s) = store();
        let (a, b) = (t("a"), t("b"));
        s.migrate_names().unwrap();
        let pa = project("p1", "api", Some("o"), "2026-01-01T00:00:00Z");
        let pb = project("p2", "api", Some("o"), "2026-01-01T00:00:00Z");
        s.reconcile(&a, std::slice::from_ref(&pa)).unwrap();
        s.reconcile(&b, std::slice::from_ref(&pb)).unwrap();
        // b is away; a is renamed at 10:00.
        s.reconcile(&a, &[renamed(pa.clone(), "Gateway", "2026-12-17T10:00:00Z")]).unwrap();
        // b comes back renamed at 11:00 by another host: later, so it wins.
        s.reconcile(&b, &[renamed(pb.clone(), "Edge", "2026-12-17T11:00:00Z")]).unwrap();
        let sent = s.take_renames(&[a.clone(), b.clone()]).unwrap();
        assert_eq!(names(&sent), vec![("a".into(), "p1".into(), "Edge".into())]);
        let notices = s.name_notices().unwrap();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].1, NameNotice::Replaced { winner: "Edge".into(), winner_target: b.clone(), replaced: "Gateway".into(), replaced_target: a.clone() });
        s.name_notices_shown(&[notices[0].0]).unwrap();
        assert!(s.name_notices().unwrap().is_empty());

        // The other way round: b comes back with an earlier rename; the project's name stays.
        let (_d, mut s) = store();
        s.migrate_names().unwrap();
        s.reconcile(&a, std::slice::from_ref(&pa)).unwrap();
        s.reconcile(&b, std::slice::from_ref(&pb)).unwrap();
        s.reconcile(&a, &[renamed(pa, "Gateway", "2026-12-17T10:00:00Z")]).unwrap();
        s.reconcile(&b, &[renamed(pb, "Edge", "2026-12-17T09:00:00Z")]).unwrap();
        let sent = s.take_renames(&[a.clone(), b.clone()]).unwrap();
        assert_eq!(names(&sent), vec![("b".into(), "p2".into(), "Gateway".into())]);
        let notices = s.name_notices().unwrap();
        assert_eq!(notices[0].1, NameNotice::Replaced { winner: "Gateway".into(), winner_target: a, replaced: "Edge".into(), replaced_target: b });
    }

    #[test]
    fn a_rename_after_the_current_name_wins_whatever_the_clocks_say() {
        let (_d, mut s) = store();
        let (a, b) = (t("a"), t("b"));
        s.migrate_names().unwrap();
        let pa = project("p1", "api", Some("o"), "2026-01-01T00:00:00Z");
        let pb = project("p2", "api", Some("o"), "2026-01-01T00:00:00Z");
        s.reconcile(&a, std::slice::from_ref(&pa)).unwrap();
        s.reconcile(&b, std::slice::from_ref(&pb)).unwrap();
        // b's clock is ten minutes fast: renamed "Edge" at 12:10 by its clock.
        let pb = renamed(pb, "Edge", "2026-12-17T12:10:00Z");
        s.reconcile(&b, std::slice::from_ref(&pb)).unwrap();
        let sent = s.take_renames(&[a.clone(), b.clone()]).unwrap();
        assert_eq!(names(&sent), vec![("a".into(), "p1".into(), "Edge".into())]);
        let la = apply(&mut s, &a, vec![pa], &sent);
        // Then the user renames on a at 12:02 by a's clock: it came after "Edge", so it wins.
        let pa = renamed(la[0].clone(), "Gateway", "2026-12-17T12:02:00Z");
        s.reconcile(&a, std::slice::from_ref(&pa)).unwrap();
        let sent = s.take_renames(&[a.clone(), b.clone()]).unwrap();
        assert_eq!(names(&sent), vec![("b".into(), "p2".into(), "Gateway".into())], "never reverted to Edge");
        assert!(s.name_notices().unwrap().is_empty(), "nothing was replaced: {:?}", s.name_notices().unwrap());
        apply(&mut s, &b, vec![pb], &sent);
        assert!(s.take_renames(&[a, b]).unwrap().is_empty());
    }

    #[test]
    fn registrations_without_a_known_identity_and_forks_are_untouched() {
        let (_d, mut s) = store();
        let (a, b) = (t("a"), t("b"));
        s.reconcile(&a, &[project("p1", "one", None, "2026-01-01T00:00:00Z"), project("f1", "fork", Some("github.com/me/x"), "2026-01-01T00:00:00Z")]).unwrap();
        s.reconcile(&b, &[project("p2", "two", None, "2026-01-01T00:00:00Z"), project("f2", "upstream", Some("github.com/them/x"), "2026-01-01T00:00:00Z")]).unwrap();
        s.migrate_names().unwrap();
        let mut p1 = project("p1", "one", None, "2026-01-01T00:00:00Z");
        p1.name = "renamed".into();
        s.reconcile(&a, &[p1, project("f1", "fork2", Some("github.com/me/x"), "2026-01-01T00:00:00Z")]).unwrap();
        assert!(s.take_renames(&[a, b]).unwrap().is_empty());
        assert!(s.name_notices().unwrap().is_empty());
    }

    #[test]
    fn an_unanswered_rename_is_uncertain_and_never_sent_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("icons.sqlite");
        let (a, b) = (t("a"), t("b"));
        let mut s = Store::open(&path).unwrap();
        s.migrate_names().unwrap();
        let pa = project("p1", "api", Some("o"), "2026-01-01T00:00:00Z");
        let pb = project("p2", "api", Some("o"), "2026-01-01T00:00:00Z");
        s.reconcile(&a, std::slice::from_ref(&pa)).unwrap();
        s.reconcile(&b, std::slice::from_ref(&pb)).unwrap();
        s.reconcile(&a, &[renamed(pa.clone(), "Gateway", "2026-12-17T10:00:00Z")]).unwrap();
        let sent = s.take_renames(&[b.clone()]).unwrap();
        s.renames_uncertain(&[sent[0].op_id.clone()]).unwrap();
        assert!(matches!(&s.name_notices().unwrap()[0].1, NameNotice::Uncertain { name, target } if name == "Gateway" && target == &b));
        s.reconcile(&b, std::slice::from_ref(&pb)).unwrap();
        assert!(s.take_renames(&[b.clone()]).unwrap().is_empty(), "not re-sent");
        // The same after a hub restart with one on the wire.
        s.reconcile(&a, &[renamed(pa, "Edge", "2026-12-17T11:00:00Z")]).unwrap();
        assert_eq!(s.take_renames(&[b.clone()]).unwrap().len(), 1);
        drop(s);
        let mut s = Store::open(&path).unwrap();
        assert!(s.take_renames(&[b]).unwrap().is_empty());
        assert_eq!(s.name_notices().unwrap().len(), 2);
    }

    #[test]
    fn a_refused_rename_is_shown() {
        let (_d, mut s) = store();
        let (a, b) = (t("a"), t("b"));
        s.migrate_names().unwrap();
        let pa = project("p1", "api", Some("o"), "2026-01-01T00:00:00Z");
        s.reconcile(&a, std::slice::from_ref(&pa)).unwrap();
        s.reconcile(&b, &[project("p2", "api", Some("o"), "2026-01-01T00:00:00Z")]).unwrap();
        s.reconcile(&a, &[renamed(pa, "Gateway", "2026-12-17T10:00:00Z")]).unwrap();
        let sent = s.take_renames(&[b.clone()]).unwrap();
        s.rename_answered(&sent[0].op_id, Err("disk full".into())).unwrap();
        assert!(matches!(&s.name_notices().unwrap()[0].1, NameNotice::Failed { error, .. } if error == "disk full"));
        assert!(s.take_renames(&[b]).unwrap().is_empty());
    }
}
