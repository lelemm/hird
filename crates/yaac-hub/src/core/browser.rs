//! Route daemon browser calls to a window on the attach connection.

use std::collections::{HashMap, VecDeque};

use super::Key;
use yaac_protocol::attach::{BrowserDevice, BrowserHostState, BrowserHostUpdate};
use yaac_protocol::{BrowserAction, BrowserCallParams};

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
    owners: HashMap<Key, ClientKey>,
    pending: HashMap<RpcId, Pending>,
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
        let thread = (source.clone(), thread_id.clone());
        if matches!(params.action, BrowserAction::Open(_))
            && let Some(owner) = self.browser_owner(&thread)
            && !self.browser.owners.contains_key(&thread)
        {
            self.browser.owners.insert(thread.clone(), owner);
            self.publish_browser_host(&thread);
        }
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

    fn browser_owner(&self, key: &Key) -> Option<ClientKey> {
        self.browser
            .owners
            .get(key)
            .copied()
            .or_else(|| self.browser_device(BrowserDevice::Pc, ClientKey::MAX))
            .or_else(|| self.browser_device(BrowserDevice::Phone, ClientKey::MAX))
    }

    fn send_browser_host(&self, client: ClientKey, key: &Key) {
        let owner = self.browser_owner(key);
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

    fn publish_browser_host(&self, key: &Key) {
        for (&client, c) in &self.clients {
            if c.hello == Hello::Attached && c.browser_device.is_some() {
                self.send_browser_host(client, key);
            }
        }
    }

    fn refresh_browser_watches(&self) {
        for (&id, c) in &self.clients {
            if let Some(key) = &c.browser_watch {
                self.send_browser_host(id, key);
            }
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
                    self.refresh_browser_watches();
                }
            }
            BrowserHostUpdate::Watch { target, thread_id } => {
                if c.browser_device.is_some() {
                    let key = (target, thread_id);
                    c.browser_watch = Some(key.clone());
                    self.send_browser_host(client, &key);
                }
            }
            BrowserHostUpdate::Claim { target, thread_id } => {
                let key = (target, thread_id);
                if self.targets.contains_key(&key.0) && self.browser_owner(&key) == Some(client) {
                    self.browser.owners.insert(key, client);
                }
            }
            BrowserHostUpdate::Select {
                target,
                thread_id,
                device,
            } => {
                let key = (target, thread_id);
                if c.browser_device.is_none() || !self.targets.contains_key(&key.0) {
                    return;
                }
                let Some(owner) = self.browser_device(device, client) else {
                    self.send_browser_host(client, &key);
                    return;
                };
                let previous = self.browser_owner(&key);
                self.browser.owners.insert(key.clone(), owner);
                if let Some(previous) = previous.filter(|&old| old != owner) {
                    let calls: Vec<_> = self
                        .browser
                        .pending
                        .extract_if(|_, p| {
                            p.window == previous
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
                self.publish_browser_host(&key);
            }
        }
    }

    pub(super) fn route_theme(
        &mut self,
        source: &TargetId,
        generation: u64,
        peer_id: RpcId,
        params: yaac_protocol::ThemeCallParams,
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
        thread_id: yaac_protocol::ThreadId,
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
            && let Some(owner) = self.browser_owner(&thread)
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
                    "No YAAC window is open for this theme request"
                } else {
                    "No YAAC window is open; the browser needs one"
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
        let released: Vec<_> = self
            .browser
            .owners
            .extract_if(|_, owner| *owner == window)
            .map(|(key, _)| key)
            .collect();
        for key in released {
            self.publish_browser_host(&key);
        }
        self.refresh_browser_watches();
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
