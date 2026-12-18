//! The hub's record of its tailnet operations (`<data>/tailnet/ops.json`): each **Use
//! Tailscale**, **Add machine…** and tailnet **Remove** is written before its first step is
//! sent, with each step as it begins, and removed when it ends. An operation still there when
//! the hub starts was cut short by the hub's stop: its outcome is not known, so it is kept as
//! *interrupted*, with what may have happened, until the user dismisses it. Nothing of it is
//! sent again (invariant 10). The file holds no secret.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use hird_protocol::attach::HubTailnetInterrupted;
use hird_protocol::{OpId, TargetId};
use serde::{Deserialize, Serialize};

/// The file, under the data directory.
pub(crate) const FILE: &str = "tailnet/ops.json";

/// What an operation is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum OpKind {
    Switch,
    Add,
    Remove,
    /// **Back to SSH**.
    Revert,
}

/// An operation under way, as recorded.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Running {
    kind: OpKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<TargetId>,
    /// The target's or machine's name, for the sentence.
    name: String,
    /// The step under way (`hub/tailnet/progress` steps; `start` before any).
    step: String,
    at_ms: u64,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    #[serde(default)]
    running: BTreeMap<String, Running>,
    #[serde(default)]
    interrupted: Vec<HubTailnetInterrupted>,
}

/// The record, in memory and on disk.
#[derive(Debug, Default)]
pub(crate) struct OpLog {
    path: Option<PathBuf>,
    running: BTreeMap<String, Running>,
    interrupted: Vec<HubTailnetInterrupted>,
}

impl std::fmt::Debug for Running {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} {} at {}", self.kind, self.name, self.step)
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// What an operation cut short at `step` may have done, in words for the user.
fn interrupted_text(kind: OpKind, name: &str, step: &str) -> String {
    match (kind, step) {
        (OpKind::Switch, "start") => format!("Use Tailscale on {name} was interrupted when the hub stopped, before anything was sent. Nothing was changed: it still uses SSH."),
        (OpKind::Switch, "enroll" | "check") => format!(
            "Use Tailscale on {name} was interrupted when the hub stopped, before it finished. {name} may serve this hub over Tailscale now, but it still uses SSH. Nothing was sent again."
        ),
        (OpKind::Switch, "key") => {
            format!("{name} uses Tailscale now. The hub stopped while {name} was removing HIRD's SSH key, so the key may still be there.")
        }
        (OpKind::Switch, _) => format!(
            "{name} was switched to Tailscale, but the hub stopped before it checked that {name} answers there. Its threads are the same. HIRD's SSH key may still be on {name}."
        ),
        (OpKind::Add, _) => format!(
            "Adding {name} over Tailscale was interrupted when the hub stopped. {name} may have HIRD's service now, but it was not added. Add it again to finish."
        ),
        (OpKind::Remove, _) => format!("Removing {name} was interrupted when the hub stopped. {name} may still list this hub."),
        (OpKind::Revert, "start" | "release") => format!(
            "Back to SSH on {name} was interrupted when the hub stopped. {name} may no longer serve this hub over Tailscale, but it still uses Tailscale here."
        ),
        (OpKind::Revert, _) => format!("Back to SSH on {name} was interrupted when the hub stopped. Check its route in Settings → Targets."),
    }
}

impl OpLog {
    /// The record of the hub whose data directory is `data_dir`. What was running is now
    /// interrupted, and the file says so at once.
    pub(crate) fn load(data_dir: &Path) -> Self {
        let path = data_dir.join(FILE);
        let stored: Stored = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut log = Self { path: Some(path), running: BTreeMap::new(), interrupted: stored.interrupted };
        let cut = !stored.running.is_empty();
        for (op, r) in stored.running {
            log.interrupted.push(HubTailnetInterrupted { op_id: OpId::new(op), target: r.target, text: interrupted_text(r.kind, &r.name, &r.step), at_ms: r.at_ms });
        }
        if cut {
            log.save();
        }
        log
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        if self.running.is_empty() && self.interrupted.is_empty() {
            let _ = std::fs::remove_file(path);
            return;
        }
        let stored = Stored { running: self.running.clone(), interrupted: self.interrupted.clone() };
        let Some(dir) = path.parent() else { return };
        if crate::paths::ensure_private_dir(dir).is_err() {
            return;
        }
        let mut text = serde_json::to_vec_pretty(&stored).expect("the record serializes");
        text.push(b'\n');
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &text).is_ok() {
            let _ = crate::paths::make_private_file(&tmp);
            let _ = std::fs::rename(&tmp, path);
        }
    }

    /// An operation begins.
    pub(crate) fn begin(&mut self, op: &OpId, kind: OpKind, target: Option<&TargetId>, name: &str) {
        self.running.insert(op.as_str().to_owned(), Running { kind, target: target.cloned(), name: name.to_owned(), step: "start".into(), at_ms: now_ms() });
        self.save();
    }

    /// A step of `op` begins.
    pub(crate) fn step(&mut self, op: &OpId, step: &str) {
        let Some(r) = self.running.get_mut(op.as_str()) else { return };
        if r.step != step {
            step.clone_into(&mut r.step);
            self.save();
        }
    }

    /// `op` ended, whatever its outcome (the caller answered it).
    pub(crate) fn end(&mut self, op: &OpId) {
        if self.running.remove(op.as_str()).is_some() {
            self.save();
        }
    }

    /// The interrupted operations, oldest first.
    pub(crate) fn interrupted(&self) -> Vec<HubTailnetInterrupted> {
        self.interrupted.clone()
    }

    /// The user read it: forget it.
    pub(crate) fn dismiss(&mut self, op: &OpId) {
        let before = self.interrupted.len();
        self.interrupted.retain(|i| i.op_id != *op);
        if self.interrupted.len() != before {
            self.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_running_when_the_hub_stopped_is_interrupted_until_dismissed() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = OpLog::load(dir.path());
        assert!(log.interrupted().is_empty());
        log.begin(&OpId::new("op-1"), OpKind::Switch, Some(&TargetId::new("t-box")), "box");
        log.step(&OpId::new("op-1"), "enroll");
        log.begin(&OpId::new("op-2"), OpKind::Remove, None, "old");
        log.end(&OpId::new("op-2"));

        let mut again = OpLog::load(dir.path());
        let cut = again.interrupted();
        assert_eq!(cut.len(), 1);
        assert_eq!(cut[0].op_id.as_str(), "op-1");
        assert_eq!(cut[0].target, Some(TargetId::new("t-box")));
        assert!(cut[0].text.contains("box may serve this hub over Tailscale now") && cut[0].text.contains("Nothing was sent again"), "{}", cut[0].text);

        // Still there on the next start, until dismissed.
        assert_eq!(OpLog::load(dir.path()).interrupted().len(), 1);
        again.dismiss(&OpId::new("op-1"));
        assert!(OpLog::load(dir.path()).interrupted().is_empty());
        assert!(!dir.path().join(FILE).exists(), "an empty record leaves no file");
    }

    #[test]
    fn each_step_says_what_may_have_happened() {
        assert!(interrupted_text(OpKind::Switch, "box", "start").contains("Nothing was changed"));
        assert!(interrupted_text(OpKind::Switch, "box", "verify").contains("was switched to Tailscale"));
        assert!(interrupted_text(OpKind::Switch, "box", "key").contains("may still be there"));
        assert!(interrupted_text(OpKind::Add, "box", "signIn").contains("was not added"));
        assert!(interrupted_text(OpKind::Remove, "box", "release").contains("may still list this hub"));
        assert!(interrupted_text(OpKind::Revert, "box", "release").contains("still uses Tailscale here"));
    }
}
