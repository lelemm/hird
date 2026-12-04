//! Explicit public summaries and safe actions on a protocol variant newer than this client.
use serde_json::{Value, json};
use yaac_protocol::{RequestResponse, UnknownVariant};

pub const ANSWER_ELSEWHERE: &str = "Answer this request in the harness or in a compatible YAAC client.";

pub fn summary(variant: &UnknownVariant) -> Option<&str> {
    variant.fields.get("publicSummary")?.as_str().filter(|text| !text.trim().is_empty())
}

#[derive(Debug)]
pub enum Operation {
    Refresh,
    Respond(RequestResponse),
}

#[derive(Debug)]
pub struct Action<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub reason: Option<&'a str>,
    pub operation: Option<Operation>,
}

impl Action<'_> {
    pub fn descriptor(&self) -> Value {
        json!({ "id": format!("public:{}", self.id), "label": self.label,
            "enabled": self.operation.is_some(), "detail": self.reason })
    }
}

/// Generic refreshes are read-only. A pending thread request may also offer an exact
/// answer from its target. The renderer sees only the label and opaque ID of that answer.
pub fn actions(variant: &UnknownVariant, may_respond: bool) -> Vec<Action<'_>> {
    let mut ids = std::collections::HashSet::new();
    variant.fields.get("publicActions").and_then(Value::as_array).into_iter().flatten()
        .filter_map(|raw| {
            let id = raw["id"].as_str().filter(|id| !id.trim().is_empty() && id.len() <= 128)?;
            let label = raw["label"].as_str().filter(|label| !label.trim().is_empty())?;
            if !ids.insert(id) { return None; }
            let public_reason = raw["detail"].as_str().filter(|reason| !reason.trim().is_empty());
            let (operation, reason) = if raw["enabled"] != true {
                (None, public_reason.or(Some("This action is unavailable.")))
            } else if !raw["input"].is_null() && raw["input"] != "none" {
                (None, Some("This action needs input this YAAC client cannot provide."))
            } else {
                match raw["kind"].as_str() {
                    Some("refresh") => (Some(Operation::Refresh), None),
                    Some("respond") if may_respond && raw["response"]["requestKind"] == variant.tag("requestKind") => {
                        let response = serde_json::from_value::<RequestResponse>(raw["response"].clone()).ok()
                            .filter(|response| matches!(response, RequestResponse::Unknown(_)));
                        if let Some(response) = response { (Some(Operation::Respond(response)), None) }
                        else { (None, Some("This answer is unavailable.")) }
                    }
                    Some("respond") => (None, Some(ANSWER_ELSEWHERE)),
                    _ => (None, Some("This action needs a newer YAAC.")),
                }
            };
            Some(Action { id, label, reason, operation })
        }).collect()
}
