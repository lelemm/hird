//! One private attach route per opt-in desktop connection. Only the initiating
//! viewer may reply. Dropping the route revokes both the RDP endpoint and any
//! packets still waiting in the attach writer. Revoking the endpoint closes an
//! opening that is not already closing toward the server itself
//! (`hird_rdp::RelayHandle`'s drop queues `RelayCommand::Close` and wakes the
//! RDP worker), so every path that retires a route — client gone, driver change,
//! hide, disconnect, target loss, stall, protocol error, overflow — ends the
//! Teams channel without the viewer's own Closed.
use std::collections::VecDeque;
use std::time::Instant;

use hird_protocol::attach::{DesktopRelayEvent as Event, DesktopRelayFrame as Frame};
use hird_rdp::{RelayCommand, RelayEndpoint, RelayEvent, RelayHandle};

use super::{ClientKey, Core, DesktopRef, Desktops, ErrorCode, ErrorObject, StreamId, Value, attach, err};

const CHANNEL: &str = "com.microsoft.rdc.dvc.cpc.1";
const WINDOW: usize = 8;
// Cover slow credited transfers while bounding a stalled or missing observer.
const STALL: std::time::Duration = std::time::Duration::from_secs(15);
type Opening = (u32, u64);

pub(super) struct Relay {
    client: ClientKey,
    pub(super) owner: StreamId,
    /// A confirmed Teams calls grant: Renew is accepted (P725).
    pub(super) calls: bool,
    /// The latest Renew for the current opening, echoed when the window has room.
    renewal: Option<(Opening, u32)>,
    ready: bool,
    progress: Instant,
    handle: Option<RelayHandle>,
    opening: Option<Opening>,
    closing: bool,
    outstanding: VecDeque<Opening>,
    sender: Option<crate::client::RealtimeSender>,
    /// Test hook: withhold every Renew echo, as a lost or revoked route would.
    #[cfg(test)]
    pub(super) mute_renewals: bool,
    /// Test probe: Renew echoes sent so far.
    #[cfg(test)]
    pub(super) echoed: u32,
}

impl std::fmt::Debug for Relay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Relay")
            .field("owner", &self.owner)
            .field("outstanding", &self.outstanding.len())
            .finish_non_exhaustive()
    }
}

fn payload_size(frame: &Frame) -> usize {
    match &frame.event {
        Event::Data(bytes) => bytes.len(),
        _ => 0,
    }
}

impl Relay {
    pub(super) fn new(client: ClientKey, owner: StreamId, calls: bool) -> Self {
        Self {
            client,
            owner,
            calls,
            renewal: None,
            ready: false,
            progress: Instant::now(),
            handle: None,
            opening: None,
            closing: false,
            outstanding: VecDeque::new(),
            sender: None,
            #[cfg(test)]
            mute_renewals: false,
            #[cfg(test)]
            echoed: 0,
        }
    }

    pub(super) fn stream(&self) -> StreamId {
        StreamId(self.owner.0 | attach::RELAY_STREAM_BIT)
    }

    pub(super) fn stalled(&self, now: Instant) -> bool {
        (!self.ready || !self.outstanding.is_empty()) && now.saturating_duration_since(self.progress) >= STALL
    }

    fn input(
        &mut self,
        Frame {
            channel_id,
            generation,
            event,
        }: Frame,
    ) -> bool {
        let key = (channel_id, generation);
        match event {
            Event::Ready => {
                self.ready = true;
                true
            }
            Event::Ack => {
                // ACKs are FIFO even across closes and channel id reuse.
                if self.outstanding.front() == Some(&key) {
                    self.outstanding.pop_front();
                    self.progress = Instant::now();
                }
                true
            }
            Event::Opened | Event::Oversized(_) => false,
            // Only a calls grant negotiates Renew; anything else is a protocol error.
            Event::Renew(_) if !self.calls => false,
            // Ownership is confirmed only for the opening in progress. Silence on a
            // stale or closing one makes the viewer end its call.
            Event::Renew(nonce) => {
                #[cfg(test)]
                if self.mute_renewals {
                    return true;
                }
                if self.opening == Some(key) && !self.closing {
                    self.renewal = Some((key, nonce));
                }
                true
            }
            // A reply can race a server close or replacement.
            _ if self.opening != Some(key) || self.closing => true,
            Event::Data(_) | Event::Closed => {
                let Some(handle) = &self.handle else { return false };
                let command = if let Event::Data(data) = event {
                    RelayCommand::Send {
                        channel_id,
                        generation,
                        data,
                    }
                } else {
                    self.closing = true;
                    RelayCommand::Close { channel_id, generation }
                };
                // The worker closes the generation on queue overflow. A rejection can
                // also mean the server already closed and reopened before our next
                // wake. Keep the route so the new generation still reaches its owner.
                let _ = handle.try_send(command);
                true
            }
        }
    }

    /// Before Ready the bounded RDP queue owns the backlog. Never wait for
    /// credit on the core thread, and never skip a message within an opening.
    fn pump(&mut self, mut send: impl FnMut(Vec<u8>, usize, Instant) -> Result<(), ()>) -> Result<(), ()> {
        let Some(handle) = self.handle.as_ref().filter(|_| self.ready) else {
            return Ok(());
        };
        while let Some((queued, event)) = handle.try_recv_timed() {
            let (channel_id, generation, event) = match event {
                RelayEvent::Opened { channel_id, generation } => {
                    self.opening = Some((channel_id, generation));
                    self.closing = false;
                    (channel_id, generation, Event::Opened)
                }
                RelayEvent::Message {
                    channel_id,
                    generation,
                    data,
                } => (channel_id, generation, Event::Data(data)),
                RelayEvent::Oversized {
                    channel_id,
                    generation,
                    length,
                } => (channel_id, generation, Event::Oversized(length)),
                RelayEvent::Closed { channel_id, generation } => (channel_id, generation, Event::Closed),
            };
            let key = (channel_id, generation);
            if self.opening != Some(key) {
                continue;
            }
            if event == Event::Closed {
                self.opening = None;
            } else if self.closing {
                continue;
            }
            if self.outstanding.len() >= WINDOW {
                return Err(());
            }
            let frame = Frame {
                channel_id,
                generation,
                event,
            };
            send(frame.encode().ok_or(())?, payload_size(&frame), queued)?;
            if self.outstanding.is_empty() {
                self.progress = Instant::now();
            }
            self.outstanding.push_back(key);
        }
        // Decide on a renewal only after every queued lifecycle event: the RDP
        // worker retires a generation when it queues its Closed, so an echo before
        // draining could confirm an opening that has already ended (or been
        // replaced). A renewal waits for window room rather than revoking the
        // route; the viewer's own deadline bounds the wait.
        if let Some((key, nonce)) = self.renewal
            && self.outstanding.len() < WINDOW
        {
            self.renewal = None;
            if self.opening == Some(key) && !self.closing {
                let frame = Frame {
                    channel_id: key.0,
                    generation: key.1,
                    event: Event::Renew(nonce),
                };
                send(frame.encode().ok_or(())?, 0, Instant::now())?;
                #[cfg(test)]
                {
                    self.echoed += 1;
                }
                if self.outstanding.is_empty() {
                    self.progress = Instant::now();
                }
                self.outstanding.push_back(key);
            }
        }
        Ok(())
    }
}

impl Desktops {
    pub(super) fn start_relay(&mut self, desktop: &DesktopRef) -> Option<RelayEndpoint> {
        let d = self.desks.get_mut(desktop)?;
        let r = d.relay.as_mut()?;
        let viewer = self.viewers.get(&r.owner)?;
        let mode = d.remembered.teams_mode();
        // Switching away from calls during sign-in withdraws a calls grant entirely.
        let allowed = match mode {
            attach::DesktopTeamsMode::Off => false,
            attach::DesktopTeamsMode::Observe => !r.calls,
            attach::DesktopTeamsMode::Calls => true,
        };
        if !allowed || d.driver != Some(r.owner) || viewer.client != r.client || &viewer.desktop != desktop {
            d.relay = None;
            return None;
        }
        let (handle, endpoint) = hird_rdp::relay_pair(CHANNEL, attach::MAX_RELAY_MESSAGE);
        r.handle = Some(handle);
        Some(endpoint)
    }
}

impl Core {
    /// A change of driver revokes the route permanently for this connection.
    /// Notify the old viewer if there is room. No data follows this close.
    pub(super) fn desktop_set_driver(&mut self, desktop: &DesktopRef, stream: StreamId) {
        let Some(d) = self.desktops.desks.get_mut(desktop) else { return };
        if d.driver.replace(stream) == Some(stream) {
            return;
        }
        let Some(r) = d.relay.take() else { return };
        let Some((channel_id, generation)) = r.opening else { return };
        if r.outstanding.len() >= WINDOW {
            return;
        }
        let client = r.client;
        let r_owner = r.owner;
        let relay_stream = r.stream();
        drop(r);
        let frame = Frame {
            channel_id,
            generation,
            event: Event::Closed,
        };
        if let Some(c) = self.clients.get(&client)
            && let Some(bytes) = frame.encode()
            && let Some(viewer) = self.desktops.viewers.get_mut(&r_owner)
            && viewer.close_sender.insert(c.tx.realtime(relay_stream, 1, None)).send(bytes).is_ok()
            && self.settings.hub.diagnostic_telemetry
        {
            self.diagnostics.desktop_relay(c, true, 0, Instant::now());
        }
    }

    /// An older viewer's switch: on means observe, off means off, whatever the mode was.
    pub(super) fn desktop_observe_teams(&mut self, p: &attach::DesktopObserveTeamsParams) -> Result<Value, ErrorObject> {
        let mode = if p.enabled { attach::DesktopTeamsMode::Observe } else { attach::DesktopTeamsMode::Off };
        self.desktop_teams_mode(&p.desktop, mode)
    }

    /// Saved per desktop; the running session keeps its grant until the next connection.
    pub(super) fn desktop_teams_mode(&mut self, desktop: &DesktopRef, mode: attach::DesktopTeamsMode) -> Result<Value, ErrorObject> {
        let desks = self.desktops_loaded();
        let d = desks
            .desks
            .get_mut(desktop)
            .ok_or_else(|| err(ErrorCode::InvalidParams, "unknown desktop"))?;
        let previous = d.remembered.teams_mode();
        d.remembered.set_teams_mode(mode);
        if !desks.save() {
            if let Some(d) = desks.desks.get_mut(desktop) {
                d.remembered.set_teams_mode(previous);
            }
            return Err(err(ErrorCode::InternalError, "could not save desktop settings"));
        }
        self.desktop_changed(desktop);
        Ok(serde_json::json!({}))
    }

    #[cfg(test)]
    fn desktop_relay_input(&mut self, client: ClientKey, stream: StreamId, frame: Option<Frame>) {
        self.desktop_relay_received(client, stream, frame, Instant::now());
    }

    pub(in crate::core) fn desktop_relay_received(&mut self, client: ClientKey, stream: StreamId, frame: Option<Frame>, queued_at: Instant) {
        let picture = StreamId(stream.0 & !attach::RELAY_STREAM_BIT);
        let Some(v) = self.desktops.viewers.get(&picture).filter(|v| v.client == client) else {
            return;
        };
        let desktop = v.desktop.clone();
        let Some(d) = self.desktops.desks.get_mut(&desktop) else { return };
        let Some(r) = d.relay.as_mut().filter(|r| r.stream() == stream && r.client == client) else {
            return;
        };
        let ready = frame.as_ref().is_some_and(|f| matches!(f.event, Event::Ready | Event::Renew(_) | Event::Ack));
        if let Some(frame) = &frame
            && self.settings.hub.diagnostic_telemetry
            && let Some(c) = self.clients.get(&client)
        {
            self.diagnostics.desktop_relay(c, false, payload_size(frame), queued_at);
        }
        if !frame.is_some_and(|f| r.input(f)) {
            d.relay = None;
        } else if ready {
            self.desktop_pump_relay(&desktop);
        }
    }

    pub(super) fn desktop_pump_relay(&mut self, desktop: &DesktopRef) {
        let Some(d) = self.desktops.desks.get_mut(desktop) else { return };
        let Some(r) = d.relay.as_mut() else { return };
        let Some(c) = self.clients.get(&r.client) else {
            d.relay = None;
            return;
        };
        let stream = r.stream();
        let sender = r.sender.get_or_insert_with(|| c.tx.realtime(stream, WINDOW, None)).clone();
        if r.pump(|bytes, size, queued| {
            sender.send(bytes).map_err(|_| ())?;
            if self.settings.hub.diagnostic_telemetry {
                self.diagnostics.desktop_relay(c, true, size, queued);
            }
            Ok(())
        })
        .is_err()
        {
            d.relay = None;
        }
    }
}

#[cfg(test)]
mod tests;
