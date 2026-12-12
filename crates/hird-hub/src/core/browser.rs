//! Route daemon browser calls to a window on the attach connection.

use std::collections::{HashMap, HashSet, VecDeque};

use super::Key;
use hird_protocol::BrowserCallParams;
use hird_protocol::attach::{BrowserDevice, BrowserHostState, BrowserHostUpdate};

use super::{
    ClientKey, Core, Duration, ErrorCode, ErrorObject, Hello, Instant, Message, RpcId, TargetId,
    Value, attach, err, names, to_value,
};

const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
struct Call {
    thread: Key,
    source: TargetId,
    generation: u64,
    peer_id: RpcId,
    params: Value,
    peer_method: &'static str,
    attach_method: &'static str,
    candidates: VecDeque<ClientKey>,
    deadline: Instant,
}

#[derive(Debug)]
struct Pending {
    window: ClientKey,
    call: Call,
}

#[derive(Debug, Default)]
pub(super) struct BrowserCalls {
    serial: u64,
    activity_serial: u64,
    activity: HashMap<ClientKey, u64>,
    interactions: HashMap<Key, HashMap<ClientKey, u64>>,
    overrides: HashMap<Key, ClientKey>,
    pub(super) parents: HashMap<Key, Key>,
    // Watches, agent calls and clients that may have local tabs. Keep the last resolved
    // owner so changes to a parent or the global fallback also revoke background tabs.
    owners: HashMap<Key, Option<ClientKey>>,
    pending: HashMap<RpcId, Pending>,
}

impl BrowserCalls {
    pub(super) fn has_indexed_child(&self, parent: &Key) -> bool {
        self.parents.values().any(|candidate| candidate == parent)
    }

    pub(super) fn with_parents(parents: impl IntoIterator<Item = (Key, Key)>) -> Self {
        Self {
            parents: parents.into_iter().collect(),
            ..Self::default()
        }
    }
}

impl Core {
    pub(super) fn route_browser(
        &mut self,
        source: &TargetId,
        generation: u64,
        peer_id: RpcId,
        params: BrowserCallParams,
    ) {
        let thread_id = params.thread_id.clone();
        let payload = to_value(&attach::BrowserCallParams {
            target: source.clone(),
            call: params,
        });
        self.route_window(
            source,
            generation,
            peer_id,
            thread_id,
            payload,
            names::BROWSER_CALL,
            attach::names::BROWSER_CALL,
        );
    }

    fn browser_device(&self, device: BrowserDevice, preferred: ClientKey) -> Option<ClientKey> {
        self.clients
            .iter()
            .filter(|(_, c)| c.hello == Hello::Attached && c.browser_device == Some(device))
            .map(|(&id, _)| id)
            .min_by_key(|&id| (id != preferred, id))
    }

    fn browser_capable(&self, client: ClientKey) -> bool {
        self.clients
            .get(&client)
            .is_some_and(|c| c.hello == Hello::Attached && c.browser_device.is_some())
    }

    fn browser_default(&self) -> Option<ClientKey> {
        self.clients
            .keys()
            .copied()
            .filter(|&client| self.browser_capable(client))
            .max_by_key(|client| {
                (
                    self.browser.activity.get(client),
                    std::cmp::Reverse(*client),
                )
            })
    }

    fn browser_owner(&self, key: &Key, fallback: Option<ClientKey>) -> Option<ClientKey> {
        let mut current = key;
        let mut seen = HashSet::new();
        loop {
            if let Some(&owner) = self.browser.overrides.get(current)
                && self.browser_capable(owner)
            {
                return Some(owner);
            }
            if let Some(owner) = self.browser.interactions.get(current).and_then(|clients| {
                clients
                    .iter()
                    .filter(|&(&id, _)| self.browser_capable(id))
                    .max_by_key(|&(_, at)| at)
                    .map(|(&id, _)| id)
            }) {
                return Some(owner);
            }
            let Some(parent) = self.browser.parents.get(current) else {
                break;
            };
            if !seen.insert(current) {
                break;
            }
            current = parent;
        }
        fallback
    }

    fn track_browser_host(&mut self, key: &Key) -> Option<ClientKey> {
        if let Some(owner) = self.browser.owners.get(key) {
            return *owner;
        }
        let owner = self.browser_owner(key, self.browser_default());
        self.browser.owners.insert(key.clone(), owner);
        owner
    }

    fn send_browser_host(&self, client: ClientKey, key: &Key, owner: Option<ClientKey>) {
        let state = BrowserHostState {
            target: key.0.clone(),
            thread_id: key.1.clone(),
            device: owner.and_then(|id| self.clients.get(&id)?.browser_device),
            here: owner == Some(client),
            phone_available: self.browser_device(BrowserDevice::Phone, client).is_some(),
            pc_available: self.browser_device(BrowserDevice::Pc, client).is_some(),
        };
        self.send_to(
            client,
            Message::notification(attach::names::BROWSER_HOST_CHANGED, to_value(&state)),
        );
    }

    fn refresh_browser_hosts(&mut self, availability_changed: bool) {
        let fallback = self.browser_default();
        let changes: Vec<_> = self
            .browser
            .owners
            .iter()
            .filter_map(|(key, &previous)| {
                let owner = self.browser_owner(key, fallback);
                (owner != previous || availability_changed).then(|| (key.clone(), previous, owner))
            })
            .collect();
        for (key, previous, owner) in changes {
            self.browser.owners.insert(key.clone(), owner);
            for (&client, c) in &self.clients {
                if c.hello == Hello::Attached
                    && (c.browser_watch.as_ref() == Some(&key)
                        || (previous != owner && [previous, owner].contains(&Some(client))))
                {
                    self.send_browser_host(client, &key, owner);
                }
            }
            if previous == owner {
                continue;
            }
            let calls: Vec<_> = self
                .browser
                .pending
                .extract_if(|_, p| {
                    Some(p.window) != owner
                        && p.call.thread == key
                        && p.call.peer_method == names::BROWSER_CALL
                })
                .map(|(_, p)| p.call)
                .collect();
            for call in calls {
                self.finish_browser(
                    call,
                    Err(err(
                        ErrorCode::OutcomeUnknown,
                        "The browser host changed during the request",
                    )),
                );
            }
        }
    }

    pub(super) fn browser_lineage(&mut self, key: Key, parent: Option<&hird_protocol::Address>) {
        let parent = parent.and_then(|address| Some((address.target()?, address.thread()?)));
        if self.browser.parents.get(&key) == parent.as_ref() {
            return;
        }
        if let Some(parent) = parent {
            self.browser.parents.insert(key, parent);
        } else {
            self.browser.parents.remove(&key);
        }
        self.refresh_browser_hosts(false);
    }

    fn browser_activity(&mut self, client: ClientKey, key: Option<Key>) {
        let previous_default = self.browser_default();
        self.browser.activity_serial += 1;
        let at = self.browser.activity_serial;
        self.browser.activity.insert(client, at);
        let mut thread_changed = false;
        if let Some(key) = key {
            let previous = self.browser_owner(&key, previous_default);
            if self.browser_capable(client) {
                self.browser.overrides.remove(&key);
            }
            self.browser
                .interactions
                .entry(key.clone())
                .or_default()
                .insert(client, at);
            thread_changed = self.browser_owner(&key, previous_default) != previous;
        }
        if thread_changed || self.browser_default() != previous_default {
            self.refresh_browser_hosts(false);
        }
    }

    pub(super) fn browser_host_update(&mut self, client: ClientKey, update: BrowserHostUpdate) {
        let Some(c) = self
            .clients
            .get_mut(&client)
            .filter(|c| c.hello == Hello::Attached)
        else {
            return;
        };
        match update {
            BrowserHostUpdate::Register { device } => {
                if c.browser_device.replace(device) != Some(device) {
                    self.refresh_browser_hosts(true);
                }
            }
            BrowserHostUpdate::Watch { target, thread_id } => {
                if c.browser_device.is_some() {
                    let key = (target, thread_id);
                    c.browser_watch = Some(key.clone());
                    let owner = self.track_browser_host(&key);
                    self.send_browser_host(client, &key, owner);
                }
            }
            BrowserHostUpdate::Track { target, thread_id } => {
                // Track tabs opened locally, including by older windows. Opening a page
                // programmatically grants no ownership.
                if self.targets.contains_key(&target) {
                    self.track_browser_host(&(target, thread_id));
                }
            }
            BrowserHostUpdate::Interact { target, thread_id } => {
                if self.targets.contains_key(&target) {
                    self.browser_activity(client, Some((target, thread_id)));
                }
            }
            BrowserHostUpdate::Activity => self.browser_activity(client, None),
            BrowserHostUpdate::Select {
                target,
                thread_id,
                device,
            } => {
                let key = (target, thread_id);
                if c.browser_device.is_none() || !self.targets.contains_key(&key.0) {
                    return;
                }
                let previous = self.track_browser_host(&key);
                if let Some(owner) = self.browser_device(device, client) {
                    self.browser.overrides.insert(key.clone(), owner);
                    self.refresh_browser_hosts(false);
                } else {
                    self.send_browser_host(client, &key, previous);
                }
            }
        }
    }

    pub(super) fn route_theme(
        &mut self,
        source: &TargetId,
        generation: u64,
        peer_id: RpcId,
        params: hird_protocol::ThemeCallParams,
    ) {
        self.route_window(
            source,
            generation,
            peer_id,
            params.thread_id.clone(),
            to_value(&params),
            names::THEME_CALL,
            attach::names::THEME_CALL,
        );
    }

    fn route_window(
        &mut self,
        source: &TargetId,
        generation: u64,
        peer_id: RpcId,
        thread_id: hird_protocol::ThreadId,
        params: Value,
        peer_method: &'static str,
        attach_method: &'static str,
    ) {
        let thread = (source.clone(), thread_id);
        let mut windows: Vec<_> = self
            .clients
            .iter()
            .filter(|(_, client)| client.hello == Hello::Attached)
            .map(|(&id, client)| {
                (
                    !client.showing.contains(&thread),
                    !client.subs.contains(&thread),
                    id,
                )
            })
            .collect();
        windows.sort_unstable();
        if peer_method == names::BROWSER_CALL
            && let Some(owner) = self.track_browser_host(&thread)
        {
            windows.retain(|&(_, _, id)| id == owner);
        }
        self.offer_browser(Call {
            thread,
            source: source.clone(),
            generation,
            peer_id,
            params,
            peer_method,
            attach_method,
            candidates: windows.into_iter().map(|(_, _, window)| window).collect(),
            deadline: Instant::now() + ANSWER_TIMEOUT,
        });
    }

    fn offer_browser(&mut self, mut call: Call) {
        while let Some(window) = call.candidates.pop_front() {
            let Some(client) = self
                .clients
                .get(&window)
                .filter(|c| c.hello == Hello::Attached)
            else {
                continue;
            };
            self.browser.serial += 1;
            let id = RpcId::String(format!("browser-{}", self.browser.serial));
            let msg = Message::request(id.clone(), call.attach_method, call.params.clone());
            if client.tx.send(msg).is_ok() {
                self.browser.pending.insert(id, Pending { window, call });
                return;
            }
        }
        let theme = call.peer_method == names::THEME_CALL;
        self.finish_browser(
            call,
            Err(err(
                ErrorCode::NoWindow,
                if theme {
                    "No HIRD window is open for this theme request"
                } else {
                    "No HIRD window is open; the browser needs one"
                },
            )),
        );
    }

    pub(super) fn browser_answer(
        &mut self,
        window: ClientKey,
        id: &RpcId,
        outcome: Result<Value, ErrorObject>,
    ) {
        // A response on another attach socket cannot claim this request.
        if !self
            .browser
            .pending
            .get(id)
            .is_some_and(|p| p.window == window)
        {
            return;
        }
        let Some(Pending { call, .. }) = self.browser.pending.remove(id) else {
            return;
        };
        if outcome
            .as_ref()
            .is_err_and(|e| e.code == ErrorCode::MethodNotFound)
        {
            // The window explicitly declined the attach method, so offer it to the next one.
            self.offer_browser(call);
        } else {
            self.finish_browser(call, outcome);
        }
    }

    pub(super) fn browser_window_closed(&mut self, window: ClientKey) {
        self.browser.activity.remove(&window);
        self.browser.overrides.retain(|_, owner| *owner != window);
        self.browser.interactions.retain(|_, clients| {
            clients.remove(&window);
            !clients.is_empty()
        });
        let calls: Vec<_> = self
            .browser
            .pending
            .extract_if(|_, pending| pending.window == window)
            .map(|(_, pending)| pending.call)
            .collect();
        for call in calls {
            let error = err(
                ErrorCode::InternalError,
                "the window handling the browser request closed",
            );
            self.finish_browser(call, Err(error));
        }
        self.refresh_browser_hosts(true);
    }

    pub(super) fn browser_thread_removed(&mut self, key: &Key) {
        self.browser.owners.remove(key);
        self.browser.overrides.remove(key);
        self.browser.interactions.remove(key);
        if self.browser.parents.remove(key).is_some() {
            self.refresh_browser_hosts(false);
        }
    }

    pub(super) fn browser_target_removed(&mut self, target: &TargetId) {
        self.browser.owners.retain(|(t, _), _| t != target);
        self.browser.overrides.retain(|(t, _), _| t != target);
        self.browser.interactions.retain(|(t, _), _| t != target);
        self.browser
            .parents
            .retain(|(t, _), (parent, _)| t != target && parent != target);
        self.refresh_browser_hosts(false);
    }

    pub(super) fn browser_target_closed(&mut self, source: &TargetId) {
        self.browser
            .pending
            .retain(|_, pending| &pending.call.source != source);
    }

    pub(super) fn expire_browser_calls(&mut self, now: Instant) {
        let calls: Vec<_> = self
            .browser
            .pending
            .extract_if(|_, pending| pending.call.deadline <= now)
            .map(|(_, pending)| pending.call)
            .collect();
        for call in calls {
            let error = err(
                ErrorCode::InternalError,
                "the window did not answer the browser request in time",
            );
            self.finish_browser(call, Err(error));
        }
    }

    fn finish_browser(&mut self, call: Call, outcome: Result<Value, ErrorObject>) {
        self.respond_peer(
            &call.source,
            call.generation,
            call.peer_id,
            call.peer_method,
            outcome,
        );
    }
}
