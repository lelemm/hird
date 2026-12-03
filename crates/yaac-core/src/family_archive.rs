//! The shared Archive/Restore confirmation and its ordered member outcomes.

use yaac_protocol::attach::HubThreadFamilyForecastResult;
use yaac_protocol::{HousekeepingStatusResult, ThreadFamilyAction, ThreadFamilyForecastParams};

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
    pub members: Vec<yaac_protocol::ThreadFamilyMember>,
    pub result: Option<HousekeepingStatusResult>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewDialog {
    pub title: String,
    pub body: String,
    pub confirm: Option<&'static str>,
}

impl FamilyArchiveReview {
    pub fn dialog(&self, target_name: impl Fn(&yaac_protocol::TargetId) -> String) -> ReviewDialog {
        let verb = if self.selection.action == ThreadFamilyAction::Restore {
            "Restore"
        } else {
            "Archive"
        };
        let title = if self.bulk {
            "Archive selected families?".into()
        } else {
            format!("{verb} “{}”?", self.root_title)
        };
        let review = match &self.result {
            None => {
                return ReviewDialog {
                    title,
                    body: "Checking the family…".into(),
                    confirm: None,
                };
            }
            Some(Err(error)) => {
                return ReviewDialog {
                    title,
                    body: error.clone(),
                    confirm: None,
                };
            }
            Some(Ok(review)) => review,
        };
        let workers = review
            .members
            .iter()
            .filter(|member| member.address != review.selection.root)
            .count();
        let title = if self.bulk {
            format!("Archive {} reviewed threads?", review.members.len())
        } else {
            match workers {
                0 => title,
                1 => format!("{verb} “{}” and its one worker?", self.root_title),
                _ => format!("{verb} “{}” and its {workers} workers?", self.root_title),
            }
        };
        let mut lines = Vec::new();
        for member in &review.members {
            let mut line = member.title.clone();
            if let Some(target) = member.address.target() {
                line.push_str(&format!(" · {}", target_name(&target)));
            }
            if (self.selection.action == ThreadFamilyAction::Archive) == member.archived {
                line.push_str(if member.archived {
                    " · Already archived"
                } else {
                    " · Already active"
                });
            }
            lines.push(line);
            lines.extend(member.blockers.iter().map(|blocker| blocker.detail.clone()));
        }
        for blocker in &review.blockers {
            if let Some(member) = review
                .members
                .iter()
                .find(|member| member.address == blocker.address)
            {
                lines.push(format!("{} · {}", member.title, blocker.detail));
            } else {
                lines.push(blocker.detail.clone());
            }
        }
        if review.digest.is_some() {
            lines.push("YAAC checks for pending work and open views. It cannot always detect sessions opened outside YAAC.".into());
        }
        if review.windows_host_disk_unmeasured == Some(true)
            && (self.bulk || review.members.len() > 1)
        {
            lines.push(
                "Windows host disk not measured. YAAC uses a larger WSL guest reserve.".into(),
            );
        }
        ReviewDialog {
            title,
            body: lines.join("\n"),
            confirm: review.digest.is_some().then_some(verb),
        }
    }
}

impl FamilyArchiveReport {
    pub fn can_check_status(&self) -> bool {
        self.error.is_some()
            || self.result.as_ref().is_some_and(|result| {
                matches!(
                    result.status,
                    yaac_protocol::ThreadFamilyStatus::NeedsReconciliation
                        | yaac_protocol::ThreadFamilyStatus::Unknown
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
                yaac_protocol::ThreadFamilyDisposition::Done if member.archived == Some(true) => {
                    "Archived"
                }
                yaac_protocol::ThreadFamilyDisposition::Done => "Restored",
                yaac_protocol::ThreadFamilyDisposition::Already
                    if member.archived == Some(true) =>
                {
                    "Already archived"
                }
                yaac_protocol::ThreadFamilyDisposition::Already => "Already active",
                yaac_protocol::ThreadFamilyDisposition::Blocked => "Blocked",
                yaac_protocol::ThreadFamilyDisposition::Failed => "Failed",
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
        if result.status == yaac_protocol::ThreadFamilyStatus::NeedsReconciliation {
            lines.push("The hub will check the outcome when the participant is reachable. It will not repeat the native action.".into());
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
        if result.windows_host_disk_unmeasured == Some(true) {
            lines.push("Windows host disk not measured.".into());
        }
        if lines.is_empty() {
            lines.push("Checking the reservation and applying the reviewed changes…".into());
        }
        lines.join("\n")
    }
}
