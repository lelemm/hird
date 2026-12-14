//! The browser on the target (P622, P638): which window cast which tab, so a cast's frames and
//! state go to that window only, and `hirdd` stops a cast whose window went away.
use super::{ClientKey, Core, Target};
use hird_protocol::methods::{self, names};
use hird_protocol::{TargetBrowserCastRef, TargetId};
use serde_json::Value;
use std::collections::HashMap;

/// Casts by target and the window's own cast id.
#[derive(Default)]
pub(super) struct Casts {
    by_key: HashMap<(TargetId, String), ClientKey>,
}

impl Core {
    /// A window's `targetBrowser/cast` or `uncast` passes through: remember or forget who casts.
    pub(super) fn target_browser_routed(&mut self, client: ClientKey, target: &TargetId, method: &str, params: &Value) {
        let Some(cast) = params.get("cast").and_then(Value::as_str) else { return };
        match method {
            names::TARGET_BROWSER_CAST => {
                self.target_casts.by_key.insert((target.clone(), cast.to_owned()), client);
            }
            names::TARGET_BROWSER_UNCAST => {
                self.target_casts.by_key.remove(&(target.clone(), cast.to_owned()));
                self.browser_pictures_cast_gone(target, cast);
            }
            _ => {}
        }
    }

    /// A cast's frame or state from `hirdd`: to its window only. Returns whether it was one.
    pub(super) fn target_browser_note(&mut self, target: &TargetId, method: &str, params: Value) -> bool {
        if !matches!(method, names::TARGET_BROWSER_FRAME | names::TARGET_BROWSER_CAST_STATE) {
            return false;
        }
        let Some(cast) = params.get("cast").and_then(Value::as_str).map(str::to_owned) else { return true };
        let key = (target.clone(), cast.clone());
        let ended = params.get("ended").is_some_and(|e| !e.is_null());
        // A cast shown as desktop pictures (P747): the hub takes the frame, the client its pictures.
        if method == names::TARGET_BROWSER_FRAME && self.target_casts.by_key.contains_key(&key) && self.browser_pictures_frame(target, &params) {
            return true;
        }
        if ended {
            self.browser_pictures_cast_gone(target, &cast);
        }
        match self.target_casts.by_key.get(&key).copied() {
            Some(client) if self.clients.contains_key(&client) => {
                self.send_to(client, Self::routed_notification(target, method, params));
                if ended {
                    self.target_casts.by_key.remove(&key);
                }
            }
            _ => {
                // Nobody shows it any more: no frame is relayed, and hirdd stops the cast.
                self.target_casts.by_key.remove(&key);
                if !ended {
                    self.close_cast(target, cast);
                }
            }
        }
        true
    }

    /// The client that cast `cast` on `target`, if it is still cast.
    pub(super) fn target_cast_owner(&self, target: &TargetId, cast: &str) -> Option<ClientKey> {
        self.target_casts.by_key.get(&(target.clone(), cast.to_owned())).copied()
    }

    /// A window detached: its casts stop.
    pub(super) fn target_browser_window_closed(&mut self, client: ClientKey) {
        self.browser_pictures_client_gone(client);
        let gone: Vec<_> = self.target_casts.by_key.iter().filter(|(_, c)| **c == client).map(|(k, _)| k.clone()).collect();
        for (target, cast) in gone {
            self.target_casts.by_key.remove(&(target.clone(), cast.clone()));
            self.close_cast(&target, cast);
        }
    }

    fn close_cast(&mut self, target: &TargetId, cast: String) {
        if let Some(c) = self.targets.get_mut(target).and_then(Target::ready_conn) {
            let _ = c.session.notify::<methods::TargetBrowserCastClosed>(&TargetBrowserCastRef { cast });
        }
        self.flush(target);
    }
}
