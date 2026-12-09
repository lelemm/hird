//! A peer may propose an edit but cannot grant itself consent.
use super::*;
use hird_protocol::{
    CatalogSkillChangeParams, CatalogSkillChangeResult, CatalogSkillEdit, QuestionId, RequestId,
    RequestRespondParams, RequestResponse,
};

const TTL: Duration = Duration::from_secs(30 * 60);
const MAX_PENDING: usize = 32;

type ProposalKey = (TargetId, u64, ThreadId, RequestId);

struct Proposal {
    op_id: OpId,
    edit: CatalogSkillEdit,
    label: String,
    created: Instant,
    approved: bool,
}

#[derive(Default)]
pub(super) struct Proposals(HashMap<ProposalKey, Proposal>);

impl Proposals {
    fn propose(
        &mut self,
        key: ProposalKey,
        op_id: OpId,
        edit: CatalogSkillEdit,
    ) -> Result<String, ErrorObject> {
        self.0.retain(|_, p| p.created.elapsed() < TTL);
        let slug = edit.id.strip_prefix("hird.").unwrap_or("");
        let valid_id = !slug.is_empty()
            && slug.len() <= 64
            && slug.split('-').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            });
        let valid_op = op_id.as_str().len() == 36
            && op_id
                .as_str()
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b'-')
            && key.3.as_str() == format!("mq-{op_id}");
        let valid_revision = edit.previous_revision.as_ref().is_none_or(|r| {
            !r.is_empty()
                && r.len() <= 80
                && r.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        });
        let valid_edit = match &edit.markdown {
            Some(md) => {
                !md.trim().is_empty()
                    && md.len() <= hird_protocol::MAX_CATALOG_SKILL_BYTES
                    && (edit.previous_revision.is_some() || edit.description.is_some())
            }
            None => {
                edit.previous_revision.is_some()
                    && edit.description.is_none()
                    && edit.automatic.is_none()
            }
        };
        if !valid_id
            || !valid_op
            || !valid_revision
            || !valid_edit
            || edit
                .description
                .as_ref()
                .is_some_and(|d| hird_protocol::validate_catalog_description(d).is_err())
        {
            return Err(err(
                ErrorCode::InvalidParams,
                "Invalid catalog change proposal.",
            ));
        }
        if self.0.len() >= MAX_PENDING || self.0.contains_key(&key) {
            return Err(err(
                ErrorCode::LimitExceeded,
                "Too many pending catalog changes or duplicate proposal.",
            ));
        }
        let action = if edit.markdown.is_none() {
            "Remove"
        } else if edit.previous_revision.is_some() {
            "Update"
        } else {
            "Create"
        };
        let label = format!("{action} {}", edit.id);
        self.0.insert(
            key,
            Proposal {
                op_id,
                edit,
                label: label.clone(),
                created: Instant::now(),
                approved: false,
            },
        );
        Ok(label)
    }

    pub(super) fn answer(
        &mut self,
        target: &TargetId,
        generation: u64,
        answer: RequestRespondParams,
    ) {
        let key = (
            target.clone(),
            generation,
            answer.thread_id,
            answer.request_id,
        );
        let Some(p) = self.0.get_mut(&key) else {
            return;
        };
        if let RequestResponse::Question(answers) = answer.response
            && answers.answers.len() == 1
            && answers
                .answers
                .get(&QuestionId::new("q1"))
                .is_some_and(|a| {
                    a.selected == [p.label.as_str()] && a.other.is_none() && !a.redacted
                })
        {
            p.approved = true;
        } else {
            self.0.remove(&key);
        }
    }

    fn take(&mut self, key: &ProposalKey, op_id: &OpId) -> Result<CatalogSkillEdit, ErrorObject> {
        if self
            .0
            .get(key)
            .is_some_and(|p| p.approved && &p.op_id == op_id && p.created.elapsed() < TTL)
            && let Some(p) = self.0.remove(key)
        {
            return Ok(p.edit);
        }
        Err(err(
            ErrorCode::PolicyDenied,
            "Catalog change has no current user confirmation. Read the catalog before proposing another change.",
        ))
    }
}

impl Core {
    pub(super) fn catalog_change(
        &mut self,
        source: &TargetId,
        generation: u64,
        id: RpcId,
        params: CatalogSkillChangeParams,
    ) {
        let CatalogSkillChangeParams {
            op_id,
            thread_id,
            request_id,
            edit,
        } = params;
        let key = (source.clone(), generation, thread_id, request_id);
        let outcome = if let Some(edit) = edit {
            self.catalog_proposals
                .propose(key, op_id, edit)
                .map(|confirmation| {
                    to_value(&CatalogSkillChangeResult {
                        confirmation: Some(confirmation),
                        revision: None,
                    })
                })
        } else {
            self.catalog_proposals
                .take(&key, &op_id)
                .map(|edit| {
                    let source = source.clone();
                    let id = id.clone();
                    self.worker.submit(move |s| {
                        let outcome = s
                            .drafts
                            .edit_catalog_skill(op_id, edit)
                            .map(|revision| {
                                to_value(&CatalogSkillChangeResult {
                                    confirmation: None,
                                    revision,
                                })
                            })
                            .map_err(|e| err(ErrorCode::InvalidParams, e));
                        Some(CoreEvent::CatalogTarget {
                            source,
                            generation,
                            id,
                            changed: true,
                            outcome,
                        })
                    });
                })
                .map(|()| Value::Null)
        };
        if !matches!(&outcome, Ok(Value::Null)) {
            self.respond_peer(source, generation, id, names::CATALOG_SKILL_CHANGE, outcome);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_matching_attached_user_answer_unlocks_a_single_commit() {
        let mut pending = Proposals::default();
        let op = OpId::new("193638fe-4fe1-4e17-919c-6123503df4fa");
        let key = (
            TargetId::new("first"),
            1,
            ThreadId::new("thread"),
            RequestId::new(format!("mq-{op}")),
        );
        let edit = CatalogSkillEdit {
            id: "hird.notes".into(),
            markdown: Some("# Notes".into()),
            description: Some("Notes".into()),
            automatic: None,
            previous_revision: None,
        };
        let label = pending
            .propose(key.clone(), op.clone(), edit.clone())
            .unwrap();
        assert!(
            pending
                .propose(key.clone(), op.clone(), edit.clone())
                .is_err()
        );
        assert!(pending.take(&key, &op).is_err());
        let answer = |label: &str| RequestRespondParams {
            message_device: None,
            op_id: OpId::new("answer"),
            thread_id: key.2.clone(),
            request_id: key.3.clone(),
            response: RequestResponse::Question(hird_protocol::QuestionAnswers {
                answers: BTreeMap::from([(
                    QuestionId::new("q1"),
                    hird_protocol::QuestionAnswer {
                        selected: vec![label.into()],
                        ..Default::default()
                    },
                )]),
            }),
        };
        pending.answer(&TargetId::new("wrong"), 1, answer(&label));
        pending.answer(&key.0, 2, answer(&label));
        assert!(pending.take(&key, &op).is_err());
        pending.answer(&key.0, 1, answer("Cancel"));
        assert!(pending.take(&key, &op).is_err());

        let label = pending
            .propose(key.clone(), op.clone(), edit.clone())
            .unwrap();
        pending.answer(&key.0, 1, answer(&label));
        assert!(pending.take(&key, &OpId::new("wrong")).is_err());
        assert_eq!(pending.take(&key, &op).unwrap(), edit);
        assert!(pending.take(&key, &op).is_err());
    }
}
