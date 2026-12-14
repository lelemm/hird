//! P701. Only fixed codes and numbers cross from the attach link into a mesh reply.
//! The hub owns both the selector and the pending request. A stale attach cannot
//! upload for the link which replaced it, even if both reclaimed the same view.
use std::collections::{VecDeque, hash_map::RandomState};
use std::hash::BuildHasher;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use hird_protocol::{
    ConnectionDiagnosticsQuery, ConnectionDiagnosticsReply, ConnectionEvent, DiagnosticClient, MeshQueryResult, TargetId,
    attach::DiagnosticEvent,
    methods::names,
    rpc::{ErrorCode, Message, RpcId},
};
use serde_json::{Value, json};

use super::{Client, ClientKey, Core, Hello, err, now_ms, to_value};
use crate::{
    protocol::names as ext,
    server::Disconnect,
    tailnet::{PeerPath, PeerPaths},
};

const CLIENTS: usize = 16;
const RING: usize = 256;
const REPORT: usize = 128;
const DEADLINE: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub(super) struct Link {
    accepted: i64,
    pub(super) capable: bool,
    id: u32,
    path: Option<PeerPath>,
    stalled: Option<Instant>,
    last_stall: Option<Instant>,
    last_written: usize,
    bytes: (usize, usize),
    last_bytes: Instant,
}

impl Link {
    /// Conservative fallback until the attach has a known direct path.
    pub(super) fn constrained(&self, remote: bool) -> bool {
        self.stalled.is_some()
            || self.last_stall.is_some_and(|t| t.elapsed() <= Duration::from_secs(30))
            || (remote && self.path.is_none_or(|p| p.kind != "direct"))
    }

    pub(super) fn new(path: Option<PeerPath>) -> Self {
        Self {
            accepted: now_ms(),
            capable: false,
            id: 0,
            path,
            stalled: None,
            last_stall: None,
            last_written: 0,
            bytes: (0, 0),
            last_bytes: Instant::now(),
        }
    }
}

#[derive(Default)]
pub(super) struct Diagnostics {
    histories: VecDeque<History>,
    leases: RandomState,
    next_id: u32,
    request: u32,
    sample: Option<Instant>,
}

#[derive(Default)]
struct History {
    id: u32,
    // Process-local hash only. No view lease is retained after the socket closes.
    lease: Option<u64>,
    capable: bool,
    online: Option<ClientKey>,
    auto: bool,
    seq: u64,
    hub: VecDeque<(u64, ConnectionEvent)>,
    phone: VecDeque<(u64, DiagnosticEvent)>,
    pending: Option<Pending>,
}

struct Read {
    source: TargetId,
    generation: u64,
    peer_id: RpcId,
    id: Option<u32>,
    before: Option<(i64, u64)>,
    limit: usize,
}

struct Pending {
    read: Read,
    request: u32,
    client: ClientKey,
    deadline: Instant,
}

impl Diagnostics {
    #[cfg(test)]
    pub(super) fn relay_test_events(&self) -> Vec<&ConnectionEvent> {
        self.histories.iter().flat_map(|h| h.hub.iter().map(|(_, e)| e)).collect()
    }

    pub(super) fn desktop_relay(&mut self, c: &Client, sent: bool, size: usize, queued: Instant) {
        if let Some(h) = self.history(c.link.id) {
            h.record(now_ms(), if sent { "desktopRelaySent" } else { "desktopRelayReceived" }, i64::try_from(size).unwrap_or(i64::MAX), i64::try_from(queued.elapsed().as_micros()).unwrap_or(i64::MAX));
        }
    }

    pub(super) fn register(&mut self, client: ClientKey, c: &mut Client) {
        let lease = c.view_lease.as_ref().map(|lease| self.leases.hash_one(lease));
        let existing = self
            .histories
            .iter()
            .position(|h| lease.is_some() && h.lease == lease && h.capable == c.link.capable);
        let mut h = if let Some(i) = existing {
            self.histories.remove(i).unwrap()
        } else {
            if self.histories.len() == CLIENTS {
                // Don't evict a live phone to make room for transient local probes.
                let Some(i) = self
                    .histories
                    .iter()
                    .position(|h| h.online.is_none() && !h.capable)
                    .or_else(|| self.histories.iter().position(|h| h.online.is_none()))
                else {
                    return;
                };
                self.histories.remove(i);
            }
            self.next_id = self.next_id.wrapping_add(1).max(1);
            History {
                id: self.next_id,
                lease,
                capable: c.link.capable,
                ..History::default()
            }
        };
        h.online = Some(client);
        h.auto = true;
        c.link.id = h.id;
        h.record(c.link.accepted, "accepted", i64::from(c.remote), 0);
        if c.hello == Hello::Attached {
            h.record(now_ms(), "hello", i64::from(c.link.capable), 0);
        }
        if let Some(path) = c.link.path {
            h.path(path);
        }
        self.histories.push_back(h);
    }

    fn history(&mut self, id: u32) -> Option<&mut History> {
        self.histories.iter_mut().find(|h| h.id == id)
    }

    fn select(&self, id: Option<u32>) -> Option<&History> {
        if let Some(id) = id {
            return self.histories.iter().find(|h| h.id == id);
        }
        self.histories
            .iter()
            .rev()
            .find(|h| h.capable)
            .or_else(|| self.histories.back())
    }

    fn reply(&self, read: &Read, status: &str, enabled: bool) -> ConnectionDiagnosticsReply {
        let h = read.id.and_then(|id| self.select(Some(id)));
        let clients = self
            .histories
            .iter()
            .rev()
            .map(|h| DiagnosticClient {
                client: h.id,
                capable: h.capable,
                online: h.online.is_some(),
            })
            .collect();
        let (events, cursor) = h.map(|h| h.page(read.before, read.limit)).unwrap_or_default();
        ConnectionDiagnosticsReply {
            client: h.map(|h| h.id),
            status: status.to_owned(),
            enabled,
            clients,
            events,
            cursor,
        }
    }
}

impl History {
    fn record(&mut self, at_ms: i64, kind: &'static str, value: i64, detail: i64) {
        self.seq += 1;
        if self.hub.len() == RING {
            self.hub.pop_front();
        }
        self.hub.push_back((
            self.seq,
            ConnectionEvent {
                at_ms,
                source: "hub".into(),
                kind: kind.into(),
                value,
                detail,
            },
        ));
    }

    fn path(&mut self, path: PeerPath) {
        self.record(now_ms(), path.kind, path.handshake_ms, 0);
    }

    fn merge(&mut self, events: Vec<DiagnosticEvent>) {
        for event in events {
            if self.phone.iter().any(|(_, old)| old == &event) {
                continue;
            }
            if self.phone.len() == RING {
                self.phone.pop_front();
            }
            self.seq += 1;
            self.phone.push_back((self.seq, event));
        }
    }

    fn page(&self, before: Option<(i64, u64)>, limit: usize) -> (Vec<ConnectionEvent>, Option<String>) {
        // Stable key even across simultaneous events or a later snapshot with older timestamps.
        // Sort references and only allocate strings for the requested page.
        enum Entry<'a> {
            Hub(&'a ConnectionEvent),
            Phone(&'a DiagnosticEvent),
        }
        let mut entries: Vec<_> = self
            .hub
            .iter()
            .map(|(n, e)| ((e.at_ms, *n), Entry::Hub(e)))
            .chain(self.phone.iter().map(|(n, e)| ((e.at_ms, *n), Entry::Phone(e))))
            .filter(|(k, _)| before.is_none_or(|b| *k < b))
            .collect();
        entries.sort_unstable_by_key(|(k, _)| std::cmp::Reverse(*k));
        let cursor = (entries.len() > limit).then(|| {
            let ((at, n), _) = entries[limit - 1];
            format!("{}.{at}.{n}", self.id)
        });
        let events = entries
            .into_iter()
            .take(limit)
            .map(|(_, e)| match e {
                Entry::Hub(event) => event.clone(),
                Entry::Phone(event) => ConnectionEvent {
                    at_ms: event.at_ms,
                    source: "phone".into(),
                    kind: to_value(&event.kind).as_str().unwrap().into(),
                    value: event.value,
                    detail: event.detail,
                },
            })
            .collect();
        (events, cursor)
    }

    fn sample(&mut self, c: &mut Client, now: Instant, final_sample: bool) {
        let load = &c.tx.load;
        let link = &mut c.link;
        let bytes = (load.received_bytes.load(Relaxed), load.written_bytes.load(Relaxed));
        let pending = load.queue.pending();
        let blocked = bytes.1 == link.last_written && (load.in_flight_bytes.load(Relaxed) > 0 || pending > 0);
        let completed = load.longest_write_ms.swap(0, Relaxed);
        let mut ms = i64::try_from(completed).unwrap_or(i64::MAX);
        if blocked {
            let start = *link.stalled.get_or_insert(now);
            let elapsed = now.saturating_duration_since(start);
            if elapsed >= Duration::from_secs(1) && (final_sample || elapsed.as_secs().is_power_of_two()) {
                ms = ms.max(i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX));
            }
        } else {
            link.stalled = None;
        }
        if ms > 0 {
            link.last_stall = Some(now);
            self.record(now_ms(), "stall", ms, i64::try_from(pending).unwrap_or(i64::MAX));
        }
        if final_sample || (bytes != link.bytes && now.duration_since(link.last_bytes) >= Duration::from_secs(30)) {
            self.record(
                now_ms(),
                "bytes",
                i64::try_from(bytes.0).unwrap_or(i64::MAX),
                i64::try_from(bytes.1).unwrap_or(i64::MAX),
            );
            link.last_bytes = now;
            link.bytes = bytes;
        }
        link.last_written = bytes.1;
    }
}

fn cursor(raw: &str) -> Option<(u32, i64, u64)> {
    if raw.len() > 52 {
        return None;
    }
    let mut parts = raw.split('.');
    let id = parts.next()?.parse().ok()?;
    let at = parts.next()?.parse().ok()?;
    let seq = parts.next()?.parse().ok()?;
    (id != 0 && seq != 0 && parts.next().is_none()).then_some((id, at, seq))
}

impl Core {
    pub(super) fn diagnostic_config(&self, client: ClientKey) {
        self.send_to(
            client,
            Message::notification(
                ext::DIAGNOSTICS_CONFIG,
                json!({"enabled":self.settings.hub.diagnostic_telemetry}),
            ),
        );
    }

    pub(super) fn diagnostic_setting_changed(&mut self) {
        for (&key, c) in &self.clients {
            if c.hello == Hello::Attached {
                self.diagnostic_config(key);
            }
        }
        let mut cancelled = Vec::new();
        for h in &mut self.diagnostics.histories {
            h.auto = true;
            if !self.settings.hub.diagnostic_telemetry {
                h.phone.clear();
                if let Some(p) = h.pending.take() {
                    cancelled.push(p.read);
                }
            }
        }
        for read in cancelled {
            self.diagnostic_reply(read, "disabled");
        }
    }

    pub(super) fn diagnostic_paths(&mut self, paths: &PeerPaths) {
        for c in self.clients.values_mut() {
            let Some(ip) = c
                .socket
                .as_ref()
                .and_then(|s| s.peer_addr().ok()?.as_socket())
                .map(|a| a.ip())
            else {
                continue;
            };
            let Some(path) = paths.get(ip) else { continue };
            if c.link.path.replace(path) != Some(path)
                && let Some(h) = self.diagnostics.history(c.link.id)
            {
                h.path(path);
            }
        }
    }

    pub(super) fn diagnostic_detach(&mut self, client: ClientKey, reason: Disconnect) {
        let Some(c) = self.clients.get_mut(&client) else { return };
        if c.link.id == 0 {
            // A connection that failed before hello has no lease to reclaim.
            self.diagnostics.register(client, c);
        }
        let Some(h) = self.diagnostics.history(c.link.id) else {
            return;
        };
        h.sample(c, Instant::now(), true);
        h.record(
            now_ms(),
            match reason {
                Disconnect::PeerClosed => "peerClosed",
                Disconnect::ListenerStopped => "listenerStopped",
                Disconnect::ReadError => "readError",
                Disconnect::WriteError => "writeError",
                Disconnect::DecodeError => "decodeError",
                Disconnect::EncodeError => "encodeError",
                Disconnect::MemoryCap => "memoryCap",
                Disconnect::Backpressure => "backpressure",
                Disconnect::SocketTimeout => "socketTimeout",
            },
            0,
            0,
        );
        if h.online == Some(client) {
            h.online = None;
        }
        if let Some(p) = h.pending.take_if(|p| h.online.is_none() || p.client == client) {
            self.diagnostic_reply(p.read, "offline");
        }
    }

    pub(super) fn diagnostic_tick(&mut self, now: Instant) {
        let sample = self
            .diagnostics
            .sample
            .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1));
        if sample {
            self.diagnostics.sample = Some(now);
        }
        let mut expired = Vec::new();
        for h in &mut self.diagnostics.histories {
            if sample && let Some(c) = h.online.and_then(|k| self.clients.get_mut(&k)) {
                h.sample(c, now, false);
            }
            if let Some(p) = h.pending.take_if(|p| p.deadline <= now || h.online != Some(p.client)) {
                expired.push(p.read);
            }
        }
        for read in expired {
            self.diagnostic_reply(read, "timeout");
        }
    }

    pub(super) fn diagnostic_events(&mut self, client: ClientKey, mut params: Value) {
        if !self.settings.hub.diagnostic_telemetry {
            return;
        }
        let Some(c) = self
            .clients
            .get(&client)
            .filter(|c| c.hello == Hello::Attached && c.link.capable)
        else {
            return;
        };
        let Some(h) = self.diagnostics.history(c.link.id).filter(|h| h.online == Some(client)) else {
            return;
        };
        let Some(request) = params["requestId"].as_u64().and_then(|n| u32::try_from(n).ok()) else {
            return;
        };
        if request == 0 {
            if !h.auto {
                return;
            }
        } else if !h
            .pending
            .as_ref()
            .is_some_and(|p| p.request == request && p.client == client && Instant::now() <= p.deadline)
        {
            return;
        }
        if !params["events"].as_array().is_some_and(|a| a.len() <= REPORT) {
            return;
        }
        let Ok(events) = serde_json::from_value::<Vec<DiagnosticEvent>>(params["events"].take()) else {
            return;
        };
        // Preserve integer precision in the daemon and in the agent's cursor.
        const SAFE: i64 = (1 << 53) - 1;
        if events
            .iter()
            .any(|e| [e.at_ms, e.value, e.detail].iter().any(|v| !(-SAFE..=SAFE).contains(v)))
        {
            return;
        }
        h.merge(events);
        if request == 0 {
            h.auto = false;
        } else if let Some(p) = h.pending.take() {
            self.diagnostic_reply(p.read, "fresh");
        }
    }

    pub(super) fn diagnostic_query(
        &mut self,
        source: &TargetId,
        generation: u64,
        peer_id: RpcId,
        q: &ConnectionDiagnosticsQuery,
    ) {
        let fresh = q.fresh == Some(true);
        let mut id = q.client;
        let mut before = None;
        if let Some(raw) = &q.cursor {
            let Some((client, at, seq)) = cursor(raw).filter(|(client, _, _)| !fresh && id.is_none_or(|i| i == *client)) else {
                self.respond_peer(
                    source,
                    generation,
                    peer_id,
                    names::MESH_QUERY,
                    Err(err(ErrorCode::InvalidParams, "Invalid connection diagnostics cursor.")),
                );
                return;
            };
            id = Some(client);
            before = Some((at, seq));
        }
        let id = self.diagnostics.select(id).map(|h| h.id);
        let read = Read {
            source: source.clone(),
            generation,
            peer_id,
            id,
            before,
            limit: q.limit.unwrap_or(20).clamp(1, 50) as usize,
        };
        let enabled = self.settings.hub.diagnostic_telemetry;
        let request = self.diagnostics.request.wrapping_add(1).max(1);
        let status = match id.and_then(|id| self.diagnostics.history(id)) {
            None => "unknown",
            Some(h) if h.online.is_none() => "offline",
            Some(_) if !fresh => "cached",
            Some(_) if !enabled => "disabled",
            Some(h) if !h.capable => "unsupported",
            Some(h) if h.pending.is_some() => "busy",
            Some(h) => {
                let client = h.online.unwrap();
                h.pending = Some(Pending {
                    read,
                    client,
                    request,
                    deadline: Instant::now() + DEADLINE,
                });
                self.diagnostics.request = request;
                self.send_to(
                    client,
                    Message::notification(ext::DIAGNOSTICS_REQUEST, json!({"requestId":request})),
                );
                return;
            }
        };
        self.diagnostic_reply(read, status);
    }

    fn diagnostic_reply(&mut self, read: Read, status: &str) {
        let page = self.diagnostics.reply(&read, status, self.settings.hub.diagnostic_telemetry);
        self.respond_peer(
            &read.source,
            read.generation,
            read.peer_id,
            names::MESH_QUERY,
            Ok(to_value(&MeshQueryResult::ConnectionDiagnostics(page))),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::attach::DiagnosticKind;

    #[test]
    fn independent_rings_are_bounded_and_ties_page_without_duplicates() {
        let mut h = History {
            id: 1,
            ..History::default()
        };
        for n in 0..300 {
            h.record(1, "bytes", n, 0);
            h.merge(vec![DiagnosticEvent {
                at_ms: 1,
                kind: DiagnosticKind::Answered,
                value: n,
                detail: 0,
            }]);
        }
        assert_eq!(h.hub.len(), RING);
        assert_eq!(h.phone.len(), RING);
        let mut before = None;
        let mut all = Vec::new();
        loop {
            let (page, next) = h.page(before, 50);
            assert!(page.len() <= 50);
            all.extend(page);
            let Some(next) = next else { break };
            let (id, at, n) = cursor(&next).unwrap();
            assert_eq!(id, 1);
            before = Some((at, n));
        }
        assert_eq!(all.len(), RING * 2);
        for (i, pair) in all.chunks_exact(2).enumerate() {
            assert_eq!(pair[0].source, "phone");
            assert_eq!(pair[1].source, "hub");
            assert_eq!(pair[0].value, pair[1].value);
            assert_eq!(pair[0].value, 299 - i64::try_from(i).unwrap());
        }
    }
}
