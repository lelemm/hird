//! Bytes per method and event kind on one link, for load diagnostics (P617). Counts frames
//! as they are queued or decoded; never message content beyond the method and event kind.
use std::collections::HashMap;

use serde_json::{Value, json};

use crate::rpc::Message;

/// Frames and bytes per key, each way.
#[derive(Clone, Debug, Default)]
pub struct WireStats {
    by_key: HashMap<(bool, String), (u64, u64)>,
}

impl WireStats {
    /// Counts one frame of `bytes` under `key`; `inbound` is the direction.
    pub fn record(&mut self, inbound: bool, key: &str, bytes: usize) {
        if let Some(entry) = self.by_key.get_mut(&(inbound, key.to_owned())) {
            entry.0 += 1;
            entry.1 += bytes as u64;
            return;
        }
        self.by_key.insert((inbound, key.to_owned()), (1, bytes as u64));
    }

    /// The heaviest `limit` keys each way: `{ in: [{ key, frames, bytes }], out: [...] }`.
    pub fn snapshot(&self, limit: usize) -> Value {
        let side = |inbound: bool| {
            let mut rows: Vec<_> = self.by_key.iter().filter(|((dir, _), _)| *dir == inbound).collect();
            rows.sort_by_key(|(_, (_, bytes))| std::cmp::Reverse(*bytes));
            rows.into_iter().take(limit).map(|((_, key), (frames, bytes))| json!({ "key": key, "frames": frames, "bytes": bytes })).collect::<Vec<_>>()
        };
        json!({ "in": side(true), "out": side(false) })
    }
}

/// The key a message is counted under: its method, with the event kind for a thread event
/// (also inside the attach protocol's routed `hub/notification`); a reply is `reply`, or
/// `reply <method>` when `answered` names the request.
pub fn message_key(message: &Message, answered: Option<&str>) -> String {
    match message {
        Message::Request { method, .. } => method.clone(),
        Message::Notification { method, params } => {
            let (inner, params) = if method == crate::attach::names::NOTIFICATION {
                (params.get("method").and_then(Value::as_str).unwrap_or("?"), params.get("params"))
            } else {
                (method.as_str(), Some(params))
            };
            match params.and_then(|p| p.pointer("/event/type")).and_then(Value::as_str) {
                Some(kind) if inner == crate::methods::names::THREAD_EVENT => format!("{inner} {kind}"),
                _ => inner.to_owned(),
            }
        }
        Message::Response { .. } | Message::Error { .. } => match answered {
            Some(method) => format!("reply {method}"),
            None => "reply".to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_name_the_method_and_the_event_kind() {
        let event = Message::notification("thread/event", json!({ "threadId": "t", "event": { "type": "itemDelta" } }));
        assert_eq!(message_key(&event, None), "thread/event itemDelta");
        let routed = Message::notification("hub/notification", json!({ "target": "x", "method": "thread/event", "params": { "event": { "type": "turnStarted" } } }));
        assert_eq!(message_key(&routed, None), "thread/event turnStarted");
        let updated = Message::notification("hub/notification", json!({ "target": "x", "method": "thread/updated", "params": {} }));
        assert_eq!(message_key(&updated, None), "thread/updated");
        let reply = Message::Response { id: crate::rpc::RpcId::Number(1), result: json!({}) };
        assert_eq!(message_key(&reply, Some("thread/read")), "reply thread/read");
        let mut stats = WireStats::default();
        stats.record(true, "a", 10);
        stats.record(true, "a", 5);
        stats.record(false, "b", 1);
        assert_eq!(stats.snapshot(5), json!({ "in": [{ "key": "a", "frames": 2, "bytes": 15 }], "out": [{ "key": "b", "frames": 1, "bytes": 1 }] }));
    }
}
