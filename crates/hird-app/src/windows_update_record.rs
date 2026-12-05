//! Durable outcomes for the two binaries serviced by Windows Setup.
use std::io::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};
use hird_hub::service_update::{REPORT_FOR, now_ms};
use hird_protocol::{
    OpId,
    attach::{
        HostUpdateProgress,
        host_update::{CLEARED, FAILED, SUCCEEDED},
    },
};

const FILE: &str = "windows-update.json";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Outcome {
    Running,
    Done,
    Failed,
}

#[derive(Clone, Copy)]
pub(crate) enum Step {
    Preflight,
    Windows,
    Wsl,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Record {
    pub(crate) op: OpId,
    pub(crate) build: String,
    pub(crate) preflight: Option<Outcome>,
    pub(crate) windows: Option<Outcome>,
    pub(crate) wsl: Option<Outcome>,
    pub(crate) message: Option<String>,
    at_ms: i64,
}

impl Record {
    pub(crate) fn new(op: OpId, build: &str) -> Self {
        Self {
            op,
            build: build.into(),
            preflight: None,
            windows: None,
            wsl: None,
            message: None,
            at_ms: now_ms(),
        }
    }

    pub(crate) fn read(dir: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(dir.join(FILE)).ok()?).ok()
    }

    pub(crate) fn set(
        &mut self,
        dir: &Path,
        step: Step,
        outcome: Outcome,
        message: Option<String>,
    ) -> Result<(), String> {
        *match step {
            Step::Preflight => &mut self.preflight,
            Step::Windows => &mut self.windows,
            Step::Wsl => &mut self.wsl,
        } = Some(outcome);
        self.message = message;
        self.at_ms = now_ms();
        self.write(dir)
            .map_err(|e| format!("Could not save the Windows update outcome: {e}"))
    }

    fn write(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut tmp, self).map_err(std::io::Error::other)?;
        tmp.flush()?;
        tmp.as_file().sync_all()?;
        tmp.persist(dir.join(FILE))?;
        Ok(())
    }

    /// Record the beginning before acting. If the process goes away, Running is uncertain.
    pub(crate) fn run(
        &mut self,
        dir: &Path,
        step: Step,
        action: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        self.set(dir, step, Outcome::Running, None)?;
        match action() {
            Ok(()) => self.set(dir, step, Outcome::Done, None),
            Err(why) => {
                self.set(dir, step, Outcome::Failed, Some(why.clone()))?;
                Err(why)
            }
        }
    }

    /// Finish the WSL hub step using the service's durable health-check result.
    /// The target's hirdd is updated separately, through the ordinary handover.
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn settle_wsl_service(dir: &Path) -> std::io::Result<()> {
        use hird_hub::service_update::{State, read_record};

        let Some(mut record) = Self::read(dir) else { return Ok(()) };
        let Some(service) = read_record(dir)? else { return Ok(()) };
        if record.wsl != Some(Outcome::Running) || record.windows != Some(Outcome::Done)
            || record.op != service.op_id || record.build != service.to
        {
            return Ok(());
        }
        match service.state {
            State::Succeeded => {
                record.wsl = Some(Outcome::Done);
                record.message = None;
            }
            State::RolledBack | State::Failed => {
                record.wsl = Some(Outcome::Failed);
                let why = service.message.as_deref().unwrap_or("The WSL hub update did not succeed.");
                record.message = Some(format!("Windows Setup finished. {why} Choose Update again to recover the WSL hub."));
            }
            State::Restarting | State::Checking => return Ok(()),
        }
        // Preserve the time of the result even if we only learn it on a later start.
        record.at_ms = service.at_ms;
        record.write(dir)
    }

    pub(crate) fn recent(&self) -> bool {
        now_ms().saturating_sub(self.at_ms) < REPORT_FOR.as_millis() as i64
    }

    pub(crate) fn reached(&self, build: &str) -> bool {
        use hird_core::update::build_number;
        build_number(&self.build).zip(build_number(build)).is_some_and(|(wanted, actual)| actual >= wanted)
    }

    fn expired_report(&self) -> HostUpdateProgress {
        HostUpdateProgress {
            op_id: self.op.clone(),
            build: self.build.clone(),
            phase: CLEARED.into(),
            done: 0,
            total: 0,
            message: None,
        }
    }

    #[cfg(any(windows, test))]
    pub(crate) fn native_report(&self, own: &str) -> HostUpdateProgress {
        let Some(mut progress) = self.report(own, None) else { return self.expired_report() };
        if progress.phase == FAILED && self.reached(own) {
            progress.phase = SUCCEEDED.into();
            progress.message = Some(format!("Windows is running HIRD {own}."));
        }
        progress
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn wsl_report(&self, hub: &str, windows: Option<&str>, service_failure: Option<String>) -> HostUpdateProgress {
        let Some(mut progress) = self.report(hub, service_failure) else { return self.expired_report() };
        if self.reached(hub) {
            match windows {
                Some(windows) if self.reached(windows) => {
                    progress.phase = SUCCEEDED.into();
                    progress.message = Some(format!("Windows (HIRD {windows}) and the WSL hub (HIRD {hub}) are up to date."));
                }
                Some(windows) => {
                    progress.phase = FAILED.into();
                    progress.message = Some(format!("The WSL hub runs HIRD {hub}. Windows still needs HIRD {} (installed: {windows}). Run Windows Setup to finish the update.", self.build));
                }
                None => {
                    progress.phase = FAILED.into();
                    progress.message = Some(format!("The WSL hub runs HIRD {hub}. The installed Windows build could not be verified."));
                }
            }
        } else if progress.phase == SUCCEEDED {
            progress.phase = FAILED.into();
            progress.message = Some(format!("The WSL hub still needs HIRD {} (running: {hub}).", self.build));
        }
        progress
    }

    fn report(
        &self,
        own: &str,
        service_failure: Option<String>,
    ) -> Option<HostUpdateProgress> {
        if !self.recent() {
            return None;
        }
        let (phase, message) = if let Some(why) = &self.message {
            (FAILED, why.clone())
        } else if let Some(why) = service_failure {
            (
                FAILED,
                format!(
                    "Windows Setup finished. {why} Choose Update again to recover the WSL hub."
                ),
            )
        } else if self.windows == Some(Outcome::Done)
            && self.wsl == Some(Outcome::Running)
            && self.build == own
        {
            (
                SUCCEEDED,
                format!(
                    "Windows Setup finished and the WSL hub is answering on HIRD {}.",
                    self.build
                ),
            )
        } else if self.wsl == Some(Outcome::Done)
            || (self.windows == Some(Outcome::Done) && self.build == own)
        {
            (
                SUCCEEDED,
                format!(
                    "Windows Setup finished and the hub is answering on HIRD {}.",
                    self.build
                ),
            )
        } else if self.windows == Some(Outcome::Running) && self.wsl.is_none() && self.build == own
        {
            (
                SUCCEEDED,
                format!(
                    "Windows Setup finished and the native hub is answering on HIRD {}.",
                    self.build
                ),
            )
        } else {
            let step = if self.wsl == Some(Outcome::Running) {
                "Windows Setup finished. The WSL hub update outcome is uncertain."
            } else if self.windows == Some(Outcome::Running) {
                "The Windows Setup outcome is uncertain."
            } else {
                "The Windows update preflight did not report completion."
            };
            (
                FAILED,
                format!("{step} Check the update log. Choose Update to recover."),
            )
        };
        Some(HostUpdateProgress {
            op_id: self.op.clone(),
            build: self.build.clone(),
            phase: phase.into(),
            done: 0,
            total: 0,
            message: Some(message),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_windows_success_and_wsl_failure_for_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let mut r = Record::new(OpId::new("step-1"), "0.1.0+2");
        r.run(path, Step::Preflight, || Ok(())).unwrap();
        r.run(path, Step::Windows, || Ok(())).unwrap();
        let error =
            "Windows Setup finished. The WSL hub could not be replaced. Choose Update to recover.";
        assert_eq!(
            r.run(path, Step::Wsl, || Err(error.into())),
            Err(error.into())
        );
        let r = Record::read(path).unwrap();
        assert_eq!(r.preflight, Some(Outcome::Done));
        assert_eq!(r.windows, Some(Outcome::Done));
        assert_eq!(r.wsl, Some(Outcome::Failed));
        assert_eq!(
            r.report("0.1.0+1", None).unwrap().message.as_deref(),
            Some(error)
        );
    }

    #[test]
    fn wsl_recovery_requires_both_components_and_preserves_the_original_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let mut record = Record::new(OpId::new("failed-1081"), "0.1.0+1081");
        record.set(path, Step::Preflight, Outcome::Failed, Some("powershell exited with 1".into())).unwrap();
        let original = std::fs::read(path.join(FILE)).unwrap();

        let report = |hub, windows| record.wsl_report(hub, windows, None);
        assert_eq!(report("0.1.0+1080", Some("0.1.0+1081")).phase, FAILED);
        let pending = report("0.1.0+1081", Some("0.1.0+1080"));
        assert_eq!(pending.phase, FAILED);
        assert!(pending.message.unwrap().contains("Windows still needs HIRD 0.1.0+1081"));
        let unknown = report("0.1.0+1081", None);
        assert_eq!(unknown.phase, FAILED);
        assert!(unknown.message.unwrap().contains("could not be verified"));

        for (hub, windows) in [("0.1.0+1081", "0.1.0+1081"), ("0.1.0+1082", "0.1.0+1083")] {
            let recovered = report(hub, Some(windows));
            assert_eq!(recovered.phase, SUCCEEDED);
            assert_eq!(recovered.op_id, record.op);
            assert!(!recovered.message.unwrap().contains("powershell"));
        }
        assert_eq!(std::fs::read(path.join(FILE)).unwrap(), original);
    }

    #[test]
    fn an_outcome_ages_out_even_when_the_record_is_already_loaded() {
        let mut record = Record::new(OpId::new("expired"), "0.1.0+1081");
        record.message = Some("old failure".into());
        assert_eq!(record.wsl_report("0.1.0+1080", None, None).phase, FAILED);
        record.at_ms -= REPORT_FOR.as_millis() as i64;
        let expired = record.wsl_report("0.1.0+1080", None, None);
        assert_eq!(expired.phase, CLEARED);
        assert_eq!(expired.op_id, record.op);
        assert!(expired.message.is_none());
        assert_eq!(record.native_report("0.1.0+1080").phase, CLEARED);
    }

    #[test]
    fn the_wsl_hub_step_settles_only_from_its_own_terminal_service_record() {
        use hird_hub::service_update::{self, Scope, State};

        for (state, expected) in [
            (State::Checking, Outcome::Running),
            (State::Succeeded, Outcome::Done),
            (State::RolledBack, Outcome::Failed),
            (State::Failed, Outcome::Failed),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path();
            let mut r = Record::new(OpId::new("wsl"), "0.1.0+1090");
            r.set(path, Step::Windows, Outcome::Done, None).unwrap();
            r.set(path, Step::Wsl, Outcome::Running, None).unwrap();
            let mut service = service_update::Record {
                op_id: OpId::new("unrelated"), from: "0.1.0+1087".into(), to: r.build.clone(),
                scope: Scope::System, unit: "hird-hub.service".into(),
                state, at_ms: r.at_ms + 1, message: Some("service diagnostic".into()),
            };
            service_update::write_record(path, &service).unwrap();
            Record::settle_wsl_service(path).unwrap();
            assert_eq!(Record::read(path).unwrap().wsl, Some(Outcome::Running));
            service.op_id = r.op.clone();
            service_update::write_record(path, &service).unwrap();
            Record::settle_wsl_service(path).unwrap();
            let saved = Record::read(path).unwrap();
            assert_eq!(saved.wsl, Some(expected));
            assert_eq!(saved.windows, Some(Outcome::Done));
            if expected == Outcome::Failed {
                let message = saved.message.unwrap();
                assert!(message.contains("service diagnostic"));
                assert!(message.contains("Choose Update again"));
            } else {
                assert!(saved.message.is_none());
            }
            if expected != Outcome::Running {
                assert_eq!(saved.at_ms, service.at_ms);
            }
        }
    }

    #[test]
    fn interrupted_setup_is_uncertain_until_the_new_native_hub_answers() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Record::new(OpId::new("step-2"), "0.1.0+2");
        r.set(dir.path(), Step::Windows, Outcome::Running, None)
            .unwrap();
        let r = Record::read(dir.path()).unwrap();
        assert!(
            r.report("0.1.0+1", None)
                .unwrap()
                .message
                .unwrap()
                .contains("uncertain")
        );
        assert_eq!(r.report("0.1.0+2", None).unwrap().phase, "succeeded");
    }
}
