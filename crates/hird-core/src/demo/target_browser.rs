//! The demo hub's browser on the target (P638): one target with Edge (a paired "Work" profile,
//! an unpaired "Personal" one) and Chrome without the extension; threads' tabs; a cast that
//! sends one picture of a page and takes input. Tests read what the window sent.
use std::collections::HashMap;

use hird_protocol::TargetId;
use hird_protocol::methods::names as m;
use hird_protocol::rpc::{ErrorCode, RpcId};
use serde_json::{Value, json};

use super::{Inner, error, result, routed};

const FRAME: &[u8] = include_bytes!("target-browser-frame.jpg");
pub(crate) const PAIRING: &str = "p-demo-work";

#[derive(Debug, Default)]
pub(crate) struct DemoTargetBrowser {
    /// A thread's pairing, by (target, thread).
    threads: HashMap<(TargetId, String), String>,
    /// Tabs: (target, thread, tab, url).
    tabs: Vec<(TargetId, String, String, String)>,
    next: u64,
    seq: u64,
    /// Threads whose grant on the Work profile the user revoked (P680); the demo grants one.
    revoked: Vec<String>,
    /// What the window sent: (method, params).
    pub(crate) seen: Vec<(String, Value)>,
}

fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

impl Inner {
    fn tb_list(&self) -> Value {
        let s_grants: Vec<Value> = ["t-billing"].into_iter().filter(|t| !self.target_browser.revoked.iter().any(|r| r == t))
            .map(|t| json!({ "threadId": t, "grantedAt": 1_797_000_100_000u64 })).collect();
        json!({
            "browsers": [
                { "id": "edge", "name": "Microsoft Edge", "canOpen": true, "profiles": [
                    { "dir": "Default", "name": "Work", "extension": "installed", "connected": true,
                      "pairing": { "id": PAIRING, "grants": s_grants, "pairedAt": 1_797_000_000_000u64, "extensionVersion": "0.1.0+demo", "browserVersion": "Microsoft Edge 158.0.4370.45" } },
                    { "dir": "Profile 1", "name": "Personal", "extension": "installed", "connected": false },
                ] },
                { "id": "chrome", "name": "Google Chrome", "canOpen": true, "profiles": [
                    { "dir": "Default", "name": "Person 1", "extension": "missing", "connected": false },
                ] },
            ],
            "extensionIds": ["epdphlcmihhcbdglgplobajpclnfkfjk"],
            "listener": { "listening": true, "port": 47123 },
        })
    }

    fn tb_thread(&self, target: &TargetId, thread: &str) -> Value {
        let s = &self.target_browser;
        let pairing = s.threads.get(&(target.clone(), thread.to_owned()));
        let tabs: Vec<Value> = s.tabs.iter().filter(|(t, th, ..)| t == target && th == thread)
            .map(|(_, _, tab, url)| json!({ "tab": tab, "url": url, "title": "Customers — Contoso CRM", "loading": false })).collect();
        json!({ "threadId": thread, "pairing": pairing, "connected": pairing.is_some(), "tabs": tabs })
    }

    pub(super) fn target_browser_request(&mut self, id: RpcId, target: &TargetId, method: &str, p: &Value) {
        self.target_browser.seen.push((method.to_owned(), p.clone()));
        let thread = p.get("threadId").and_then(Value::as_str).unwrap_or("").to_owned();
        match method {
            m::TARGET_BROWSER_LIST => self.ready.push_back(result(id, self.tb_list())),
            m::TARGET_BROWSER_PAIR => self.ready.push_back(result(id, json!({ "code": "hird:47123:demo2pairing7code3for4you",
                "expiresAt": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64) + 600_000 }))),
            m::TARGET_BROWSER_UNPAIR | m::TARGET_BROWSER_REVOKE | m::TARGET_BROWSER_OPEN => {
                if method == m::TARGET_BROWSER_REVOKE {
                    self.target_browser.revoked.push(thread.clone());
                }
                self.ready.push_back(result(id, json!({})));
                let list = self.tb_list();
                self.ready.push_back(routed(target, m::TARGET_BROWSER_CHANGED, list));
            }
            m::TARGET_BROWSER_TABS => self.ready.push_back(result(id, self.tb_thread(target, &thread))),
            m::TARGET_BROWSER_USE => {
                let key = (target.clone(), thread.clone());
                match p.get("pairing").and_then(Value::as_str) {
                    Some(pairing) => { self.target_browser.threads.insert(key, pairing.to_owned()); }
                    None => {
                        self.target_browser.threads.remove(&key);
                        self.target_browser.tabs.retain(|(t, th, ..)| !(t == target && th == &thread));
                    }
                }
                self.ready.push_back(result(id, self.tb_thread(target, &thread)));
            }
            m::TARGET_BROWSER_TAB => {
                let action = &p["action"];
                match action["kind"].as_str() {
                    Some("open") if self.target_browser.threads.contains_key(&(target.clone(), thread.clone())) => {
                        self.target_browser.next += 1;
                        let tab = format!("tb-{}", self.target_browser.next);
                        let url = action["url"].as_str().unwrap_or("").to_owned();
                        self.target_browser.tabs.push((target.clone(), thread.clone(), tab, url));
                    }
                    Some("open") => return self.ready.push_back(error(id, ErrorCode::InvalidParams, "This thread does not use a browser on its machine; choose a profile first.")),
                    Some("close") => {
                        let tab = action["tab"].as_str().unwrap_or("");
                        self.target_browser.tabs.retain(|(t, th, x, _)| !(t == target && th == &thread && x == tab));
                    }
                    Some("navigate") => {
                        if let (Some(tab), Some(url)) = (action["tab"].as_str(), action["url"].as_str()) {
                            for t in self.target_browser.tabs.iter_mut().filter(|t| t.2 == tab) { t.3 = url.to_owned(); }
                        }
                    }
                    _ => {}
                }
                let state = self.tb_thread(target, &thread);
                self.ready.push_back(result(id, state.clone()));
                self.ready.push_back(routed(target, m::TARGET_BROWSER_TABS_CHANGED, state));
            }
            m::TARGET_BROWSER_CAST => {
                let cast = p["cast"].as_str().unwrap_or("").to_owned();
                let url = self.target_browser.tabs.iter().find(|t| Some(t.2.as_str()) == p["tab"].as_str()).map(|t| t.3.clone()).unwrap_or_default();
                self.ready.push_back(result(id, json!({})));
                // A tab whose address asks for it shows an agent at work (P735), its cursor drawn by
                // the client as when the cast runs on stills.
                let agent = url.contains("agent=1").then(|| json!({ "driving": true, "userControl": false, "cursor": { "x": 190, "y": 214, "pressed": false } }));
                self.ready.push_back(routed(target, m::TARGET_BROWSER_CAST_STATE, json!({ "cast": cast, "url": url, "title": "Customers — Contoso CRM", "loading": false, "agent": agent })));
                self.target_browser.seq += 1;
                let seq = self.target_browser.seq;
                self.ready.push_back(routed(target, m::TARGET_BROWSER_FRAME, json!({ "cast": cast, "seq": seq, "data": base64(FRAME), "width": 412, "height": 640 })));
            }
            m::TARGET_BROWSER_SUGGEST => {
                // A profile's history, as the demo has it (P737).
                const HISTORY: [(&str, &str); 4] = [
                    ("https://dev.azure.com/contoso/crm", "Contoso CRM — Azure DevOps"),
                    ("https://dev.azure.com/contoso/crm/_git/web/pullrequests", "Pull requests — Azure DevOps"),
                    ("https://crm.contoso.example/customers", "Customers — Contoso CRM"),
                    ("https://docs.example/devops", "DevOps guide"),
                ];
                let text = p["text"].as_str().unwrap_or("").to_owned();
                let needle = text.trim().to_lowercase();
                let suggestions: Vec<Value> = HISTORY.iter().filter(|(url, title)| !needle.is_empty()
                    && (url.to_lowercase().contains(&needle) || title.to_lowercase().contains(&needle)))
                    .map(|(url, title)| json!({ "url": url, "title": title })).collect();
                self.ready.push_back(result(id, json!({ "text": text, "suggestions": suggestions })));
            }
            m::TARGET_BROWSER_AGENT_CONTROL => {
                let take = p["take"].as_bool().unwrap_or(false);
                self.ready.push_back(result(id, json!({})));
                self.ready.push_back(routed(target, m::TARGET_BROWSER_CAST_STATE, json!({ "cast": p["cast"], "agent": { "driving": !take, "userControl": take } })));
            }
            m::TARGET_BROWSER_UNCAST | m::TARGET_BROWSER_FRAME_ACK | m::TARGET_BROWSER_INPUT => self.ready.push_back(result(id, json!({}))),
            _ => self.ready.push_back(error(id, ErrorCode::MethodNotFound, method)),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_round_trips_with_the_client_decoder() {
        let bytes = super::FRAME;
        assert_eq!(crate::target_browser::decode_base64(&super::base64(bytes)).unwrap(), bytes);
        assert_eq!(super::base64(b"hird"), "aGlyZA==");
    }
}
