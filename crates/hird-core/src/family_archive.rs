//! The shared Archive/Restore confirmation and its ordered member outcomes.

use crate::dialog_view::{Action, Block, DialogView, DialogWidth};
use hird_protocol::attach::HubThreadFamilyForecastResult;
use hird_protocol::{HousekeepingStatusResult, ThreadFamilyAction, ThreadFamilyForecastParams};

pub const REVIEW_DIALOG_ID: &str = "family-archive-review";
pub const REPORT_DIALOG_ID: &str = "family-archive-report";

#[derive(Clone, Debug)]
pub struct FamilyArchiveReview {
    pub request_id: i64,
    pub selection: ThreadFamilyForecastParams,
    pub root_title: String,
    pub bulk: bool,
    pub result: Option<Result<HubThreadFamilyForecastResult, String>>,
}

#[derive(Clone, Debug)]
pub struct FamilyArchiveReport {
    pub cleanup_id: String,
    pub members: Vec<hird_protocol::ThreadFamilyMember>,
    pub result: Option<HousekeepingStatusResult>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewDialog {
    pub title: String,
    /// Blockers, member rows, and notices in separate display groups.
    pub groups: Vec<Vec<String>>,
    pub confirm: Option<&'static str>,
}

impl ReviewDialog {
    /// Plain-text body for hosts that do not render rows separately yet.
    pub fn body(&self) -> String {
        self.groups.iter().map(|rows| rows.join("\n")).collect::<Vec<_>>().join("\n\n")
    }

    pub fn presentation(&self) -> DialogView {
        let mut view = DialogView::new(REVIEW_DIALOG_ID, &self.title, DialogWidth::Confirm);
        view.body.extend(self.groups.iter().map(|group| Block::prose(group.join("\n"))));
        if let Some(label) = self.confirm {
            view.actions.push(if label == "Delete" {
                Action::danger("confirm", label)
            } else {
                Action::primary("confirm", label).explicit(true)
            });
            view.actions.push(Action::cancel());
        } else {
            view.actions.push(Action::close());
        }
        view
    }
}

impl FamilyArchiveReview {
    pub fn dialog(&self, target_name: impl Fn(&hird_protocol::TargetId) -> String) -> ReviewDialog {
        let deleting = self.selection.action == ThreadFamilyAction::Delete;
        let verb = match self.selection.action {
            ThreadFamilyAction::Restore => "Restore",
            ThreadFamilyAction::Delete => "Delete",
            _ => "Archive",
        };
        let title = if self.bulk {
            format!("{verb} selected threads?")
        } else {
            format!("{verb} “{}”?", self.root_title)
        };
        let blocked_title = if self.bulk {
            format!("Cannot {} the selected threads yet", verb.to_lowercase())
        } else {
            format!("Cannot {} {} yet", verb.to_lowercase(), self.root_title)
        };
        let review = match &self.result {
            None => {
                return ReviewDialog {
                    title: "Checking dependencies".into(),
                    groups: Vec::new(),
                    confirm: None,
                };
            }
            Some(Err(error)) => {
                return ReviewDialog {
                    title: blocked_title,
                    groups: vec![vec![error.clone()]],
                    confirm: None,
                };
            }
            Some(Ok(review)) => review,
        };
        let legacy = review.legacy_write == Some(true);
        let can_confirm = review.digest.is_some() || (legacy && review.blockers.is_empty());
        let workers = review
            .members
            .iter()
            .filter(|member| member.address != review.selection.root)
            .count();
        let title = if !can_confirm {
            blocked_title
        } else if self.bulk {
            format!("{verb} {} reviewed threads?", review.members.len())
        } else {
            match workers {
                0 => title,
                1 => format!("{verb} “{}” and its one worker?", self.root_title),
                _ => format!("{verb} “{}” and its {workers} workers?", self.root_title),
            }
        };
        let mut rows = Vec::new();
        let mut blockers = Vec::new();
        let mut notices = Vec::new();
        let describe = |title: &str, detail: &str| {
            if let Some(rest) = detail
                .strip_prefix("This worker ")
                .or_else(|| detail.strip_prefix("This thread "))
            {
                format!("{title} {rest}")
            } else {
                format!("{title} · {detail}")
            }
        };
        for member in &review.members {
            let mut line = member.title.clone();
            if let Some(target) = member.address.target() {
                line.push_str(&format!(" · {}", target_name(&target)));
            }
            if !deleting && (self.selection.action == ThreadFamilyAction::Archive) == member.archived {
                line.push_str(if member.archived {
                    " · Already archived"
                } else {
                    " · Already active"
                });
            }
            rows.push(line);
            blockers.extend(
                member
                    .blockers
                    .iter()
                    .map(|blocker| describe(&member.title, &blocker.detail)),
            );
        }
        for blocker in &review.blockers {
            if let Some(member) = review
                .members
                .iter()
                .find(|member| member.address == blocker.address)
            {
                blockers.push(describe(&member.title, &blocker.detail));
            } else {
                blockers.push(blocker.detail.clone());
            }
        }
        if deleting && can_confirm {
            notices.push("Delete removes the reviewed conversations from their harnesses and HIRD. If removal is partial, HIRD keeps the reviewed histories for reconciliation.".into());
        }
        if review.digest.is_some() || deleting && legacy {
            notices.push("HIRD checks for pending work and open views. It cannot always detect sessions opened outside HIRD.".into());
        }
        if legacy {
            let target = review
                .selection
                .root
                .target()
                .map(|id| target_name(&id))
                .unwrap_or_default();
            notices.push(format!("The hub checks for work immediately before sending. Full protection needs the newer hirdd on {target}."));
        }
        ReviewDialog {
            title,
            groups: [blockers, rows, notices].into_iter().filter(|group| !group.is_empty()).collect(),
            confirm: can_confirm.then_some(verb),
        }
    }
}

impl FamilyArchiveReport {
    pub fn presentation(&self) -> DialogView {
        let mut view = DialogView::new(REPORT_DIALOG_ID, self.title(), DialogWidth::Confirm);
        view.body.push(Block::prose(self.body()));
        if self.can_check_status() {
            view.actions.push(Action::primary("confirm", "Check status").explicit(true));
        }
        view.actions.push(Action::close());
        view
    }

    pub fn title(&self) -> &'static str {
        if self.result.as_ref().is_some_and(|result| result.members.iter().any(|member| matches!(member.disposition,
            hird_protocol::ThreadFamilyDisposition::Deleted | hird_protocol::ThreadFamilyDisposition::Partial))) {
            "Delete results"
        } else {
            "Archive and restore results"
        }
    }

    pub fn can_check_status(&self) -> bool {
        self.error.is_some()
            || self.result.as_ref().is_some_and(|result| {
                matches!(
                    result.status,
                    hird_protocol::ThreadFamilyStatus::NeedsReconciliation
                        | hird_protocol::ThreadFamilyStatus::Unknown
                )
            })
    }

    pub fn body(&self) -> String {
        let Some(result) = &self.result else {
            return self
                .error
                .clone()
                .unwrap_or_else(|| "Waiting for the hub to accept this operation…".into());
        };
        let mut lines = Vec::new();
        for member in &result.members {
            let title = self
                .members
                .iter()
                .find(|entry| entry.address == member.address)
                .map_or_else(|| member.address.as_str(), |entry| entry.title.as_str());
            let state = match member.disposition {
                hird_protocol::ThreadFamilyDisposition::Done if member.archived == Some(true) => {
                    "Archived"
                }
                hird_protocol::ThreadFamilyDisposition::Done => "Restored",
                hird_protocol::ThreadFamilyDisposition::Already
                    if member.archived == Some(true) =>
                {
                    "Already archived"
                }
                hird_protocol::ThreadFamilyDisposition::Already => "Already active",
                hird_protocol::ThreadFamilyDisposition::Deleted => "Removed from harness",
                hird_protocol::ThreadFamilyDisposition::Partial => "Partly removed",
                hird_protocol::ThreadFamilyDisposition::Blocked => "Blocked",
                hird_protocol::ThreadFamilyDisposition::Failed => "Failed",
                _ => "Outcome unknown",
            };
            lines.push(format!("{title} · {state}"));
            if let Some(reason) = &member.reason {
                lines.push(reason.clone());
            }
        }
        if let Some(reason) = &result.stop_reason {
            lines.push(reason.clone());
        }
        if result.status == hird_protocol::ThreadFamilyStatus::NeedsReconciliation {
            let has_residuals = result.members.iter().any(|member| member.disposition == hird_protocol::ThreadFamilyDisposition::Partial);
            lines.push(if has_residuals {
                "The remaining native files need review. HIRD kept the affected threads protected."
            } else {
                "The hub will check the outcome when the participant is reachable. It will not repeat the native action."
            }.into());
        }
        if let Some(error) = &self.error {
            lines.push(error.clone());
        }
        if let Some(bytes) = result.store_growth_bytes
            && bytes != 0
        {
            lines.push(format!(
                "The checked stores grew by {} KiB. Native files may need compaction to shrink.",
                bytes.div_ceil(1024)
            ));
        }
        if lines.is_empty() {
            lines.push("Checking the reservation and applying the reviewed changes…".into());
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::{
        Address, TargetId, ThreadFamilyDisposition, ThreadFamilyMemberResult, ThreadFamilyStatus,
        ThreadId,
    };

    #[test]
    fn dependency_check_reports_progress_and_errors_without_family_jargon() {
        let mut review = FamilyArchiveReview {
            request_id: 1,
            selection: ThreadFamilyForecastParams {
                root: Address::new(&TargetId::new("local"), &ThreadId::new("root")),
                action: ThreadFamilyAction::Archive,
            },
            root_title: "Example".into(),
            bulk: true,
            result: None,
        };
        let pending = review.dialog(|_| "Local".into());
        assert_eq!(pending.title, "Checking dependencies");
        assert!(pending.groups.is_empty());
        assert_eq!(pending.confirm, None);

        review.result = Some(Err("A worker is still running.".into()));
        let error = review.dialog(|_| "Local".into());
        assert_eq!(error.title, "Cannot archive the selected threads yet");
        assert_eq!(error.body(), "A worker is still running.");
        assert_eq!(error.confirm, None);
    }

    #[test]
    fn family_archive_does_not_display_wsl_measurement_metadata() {
        let root = Address::new(&TargetId::new("local"), &ThreadId::new("root"));
        let selection = ThreadFamilyForecastParams {
            root: root.clone(),
            action: ThreadFamilyAction::Archive,
        };
        let review = FamilyArchiveReview {
            request_id: 1,
            selection: selection.clone(),
            root_title: "Example".into(),
            bulk: true,
            result: Some(Ok(HubThreadFamilyForecastResult {
                selection,
                members: vec![],
                blockers: vec![],
                digest: None,
                windows_host_disk_unmeasured: Some(true),
                legacy_write: Some(true),
            })),
        };
        let mut measured = review.clone();
        if let Some(Ok(result)) = &mut measured.result {
            result.windows_host_disk_unmeasured = None;
        }
        assert_eq!(review.dialog(|_| "WSL".into()), measured.dialog(|_| "WSL".into()));

        let mut result = HousekeepingStatusResult::new(ThreadFamilyStatus::Complete);
        result.windows_host_disk_unmeasured = Some(true);
        result.members.push(ThreadFamilyMemberResult {
            address: root.clone(),
            disposition: ThreadFamilyDisposition::Done,
            was_archived: false,
            archived: Some(true),
            native_archived: None,
            reason: None,
        });
        let report = FamilyArchiveReport {
            cleanup_id: "test".into(),
            members: vec![],
            result: Some(result),
            error: None,
        };
        assert_eq!(report.body(), format!("{} · Archived", root.as_str()));
    }
}
