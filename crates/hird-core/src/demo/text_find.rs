//! Search the synthetic fleet's messages, using small pages to exercise Load more.
use super::{ConnectionStatus, Inner, InputPart, ItemBody, RpcId, Value, json, result};

impl Inner {
    pub(super) fn find_text(&mut self, id: RpcId, params: &Value) {
        let target = params["target"].as_str().unwrap_or_default();
        let query = params["query"].as_str().unwrap_or_default().to_lowercase();
        let words: Vec<_> = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect();
        let prefix = params["prefix"] == true;
        let start = params["cursor"]
            .as_str()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or_default();
        let mut page = json!({"hits": [], "notSearched": [], "backfill": []});
        if !self
            .fleet
            .targets
            .iter()
            .any(|t| t.id.as_str() == target && t.state.status == ConnectionStatus::Connected)
        {
            page["notSearched"] = json!([{"target":target,"reason":"offline"}]);
        } else if !words.is_empty() {
            if target == "gpu-box" {
                page["backfill"] = json!([{"target":target,"indexed":37,"threads":52}]);
            }
            let mut hits = Vec::new();
            for (key, thread) in &self.fleet.threads {
                if key.target.as_str() != target {
                    continue;
                }
                for item in thread.items.iter().rev() {
                    let (kind, text) = match &item.body {
                        ItemBody::UserMessage(u) => (
                            "user",
                            u.parts
                                .iter()
                                .filter_map(|p| {
                                    if let InputPart::Text(t) = p {
                                        Some(t.text.as_str())
                                    } else {
                                        None
                                    }
                                })
                                .collect::<Vec<_>>()
                                .join(" "),
                        ),
                        ItemBody::AgentMessage(a) => ("agent", a.text.clone()),
                        ItemBody::MeshSent(m) => ("agentToAgent", m.message.text.clone()),
                        ItemBody::MeshReceived(m) => ("agentToAgent", m.message.text.clone()),
                        _ => continue,
                    };
                    let mut ranges = Vec::new();
                    let mut found = vec![false; words.len()];
                    let mut offset = 0;
                    for part in text.split_inclusive(|c: char| !c.is_alphanumeric()) {
                        let token = part.trim_end_matches(|c: char| !c.is_alphanumeric());
                        let lower = token.to_lowercase();
                        for (i, word) in words.iter().enumerate() {
                            if lower == *word
                                || (prefix && i + 1 == words.len() && lower.starts_with(word))
                            {
                                found[i] = true;
                                ranges.push(json!({"start":offset,"end":offset+token.len()}));
                            }
                        }
                        offset += part.len();
                    }
                    if found.iter().all(|v| *v) {
                        let at = item
                            .completed_at
                            .as_ref()
                            .or(item.started_at.as_ref())
                            .unwrap_or(&thread.summary.updated_at);
                        hits.push(json!({"target":target,"thread":thread.summary,"item":item.id,"kind":kind,"at":at,"snippet":text,"ranges":ranges}));
                        break;
                    }
                }
            }
            hits.sort_by(|a, b| b["at"].as_str().cmp(&a["at"].as_str()));
            if hits.len() > start + 1 {
                page["cursor"] = json!((start + 1).to_string());
            }
            page["hits"] = Value::Array(hits.into_iter().skip(start).take(1).collect());
        }
        self.ready.push_back(result(id, page));
    }
}
