//! One optional, server-opened dynamic channel. Only whole messages cross the
//! worker boundary. A channel ID may be reused even within a single session.

use std::collections::VecDeque;
use std::fmt;
use std::time::Instant;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc::Sender};

use ironrdp_core::{Encode, EncodeResult, ReadCursor, WriteCursor, decode, decode_cursor, ensure_size, impl_as_any};
use ironrdp_dvc::pdu::{DrdynvcDataPdu, DrdynvcServerPdu};
use ironrdp_dvc::{DrdynvcClient, DvcClientProcessor, DvcEncode, DvcMessage, DvcProcessor, encode_dvc_messages};
use ironrdp_pdu::rdp::vc::{ChannelControlFlags, ChannelPduHeader};
use ironrdp_pdu::{Action, PduResult, mcs, pdu_other_err};
use ironrdp_session::ActiveStage;
use ironrdp_svc::ChannelFlags;

use crate::{Control, Failure, ToWorker, Wake, lock};

const DEPTH: usize = 8;
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

#[derive(PartialEq, Eq)]
pub enum RelayCommand {
    Send { channel_id: u32, generation: u64, data: Vec<u8> },
    Close { channel_id: u32, generation: u64 },
}

#[derive(PartialEq, Eq)]
pub enum RelayEvent {
    Opened { channel_id: u32, generation: u64 },
    Message { channel_id: u32, generation: u64, data: Vec<u8> },
    Oversized { channel_id: u32, generation: u64, length: u32 },
    Closed { channel_id: u32, generation: u64 },
}

impl RelayCommand {
    fn key(&self) -> (u32, u64) {
        match self {
            Self::Send { channel_id, generation, .. } | Self::Close { channel_id, generation } => (*channel_id, *generation),
        }
    }
}

impl fmt::Debug for RelayCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Send { .. } => "Send(..)",
            Self::Close { .. } => "Close(..)",
        })
    }
}

impl fmt::Debug for RelayEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Opened { .. } => "Opened(..)",
            Self::Message { .. } => "Message(..)",
            Self::Oversized { .. } => "Oversized(..)",
            Self::Closed { .. } => "Closed(..)",
        })
    }
}

#[derive(Default)]
struct Queues {
    active: Option<(u32, u64)>,
    closing: bool,
    detached: bool,
    commands: VecDeque<RelayCommand>,
    events: VecDeque<(Instant, RelayEvent)>,
    worker: Option<Sender<ToWorker>>,
}

impl Queues {
    fn interrupt(&self) {
        if let Some(tx) = &self.worker {
            let _ = tx.send(ToWorker::Control(Control::Relay));
        }
    }

    // Cancellation replaces queued sends, including when there is no room
    // for another command. No payload enters the unbounded control queue.
    fn close(&mut self) {
        if let Some((channel_id, generation)) = self.active && !self.closing {
            self.closing = true;
            self.commands.clear();
            self.commands.push_back(RelayCommand::Close { channel_id, generation });
            self.events.retain(|(_, e)| !matches!(e, RelayEvent::Message { generation: g, .. } if *g == generation));
            self.interrupt();
        }
    }
}

/// The hub side. Dropping it permanently disables the relay in this session.
pub struct RelayHandle {
    queues: Arc<Mutex<Queues>>,
    max_message: usize,
}

/// The worker side, also usable in synthetic tests without an RDP connection.
pub struct RelayEndpoint {
    queues: Arc<Mutex<Queues>>,
    name: &'static str,
    max_message: usize,
}

impl fmt::Debug for RelayHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RelayHandle").finish_non_exhaustive()
    }
}

impl fmt::Debug for RelayEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RelayEndpoint").finish_non_exhaustive()
    }
}

/// Register one fixed channel name, with a byte limit per complete message.
pub fn relay_pair(name: &'static str, max_message: usize) -> (RelayHandle, RelayEndpoint) {
    let queues = Arc::default();
    (RelayHandle { queues: Arc::clone(&queues), max_message }, RelayEndpoint { queues, name, max_message })
}

impl RelayHandle {
    pub fn try_recv(&self) -> Option<RelayEvent> {
        self.try_recv_timed().map(|(_, event)| event)
    }

    /// Local monotonic start time for measuring RDP-to-attach queue delay.
    pub fn try_recv_timed(&self) -> Option<(Instant, RelayEvent)> {
        lock(&self.queues).events.pop_front()
    }

    /// Returns false for stale commands or when overflow forced a close.
    pub fn try_send(&self, command: RelayCommand) -> bool {
        let mut q = lock(&self.queues);
        if q.active != Some(command.key()) || q.closing {
            return false;
        }
        if let RelayCommand::Send { data, .. } = &command {
            if data.is_empty() || data.len() > self.max_message || q.commands.len() == DEPTH {
                q.close();
                return false;
            }
            q.commands.push_back(command);
            if q.commands.len() == 1 {
                q.interrupt();
            }
        } else {
            q.close();
        }
        true
    }
}

impl Drop for RelayHandle {
    fn drop(&mut self) {
        let mut q = lock(&self.queues);
        q.detached = true;
        q.events.clear();
        q.close();
    }
}

impl RelayEndpoint {
    pub fn try_recv(&self) -> Option<RelayCommand> {
        lock(&self.queues).commands.pop_front()
    }

    pub fn try_send(&self, event: RelayEvent) -> bool {
        let mut q = lock(&self.queues);
        let (id, generation) = match &event {
            RelayEvent::Opened { channel_id, generation }
            | RelayEvent::Message { channel_id, generation, .. }
            | RelayEvent::Oversized { channel_id, generation, .. }
            | RelayEvent::Closed { channel_id, generation } => (*channel_id, *generation),
        };
        let key = Some((id, generation));
        if matches!(event, RelayEvent::Opened { .. }) {
            // Preserve room for both terminal events even across rapid reopens.
            if q.detached || q.active.is_some() || q.events.len() > DEPTH - 3 {
                return false;
            }
            q.active = key;
            q.closing = false;
        } else if q.active != key {
            return false;
        } else if matches!(event, RelayEvent::Closed { .. }) {
            if q.events.len() == DEPTH {
                q.close();
            }
            q.active = None;
            q.commands.clear();
        } else if q.closing {
            return false;
        } else if let RelayEvent::Message { data, .. } = &event {
            if data.len() > self.max_message {
                let length = u32::try_from(data.len()).unwrap_or(u32::MAX);
                q.close();
                q.events.push_back((Instant::now(), RelayEvent::Oversized { channel_id: id, generation, length }));
                return false;
            }
            if q.events.len() == DEPTH {
                q.close();
                return false;
            }
        } else {
            q.close();
        }
        q.events.push_back((Instant::now(), event));
        true
    }

    pub(crate) fn bind(&self, worker: Sender<ToWorker>) {
        lock(&self.queues).worker = Some(worker);
    }

    pub(crate) fn register(self: &Arc<Self>, client: DrdynvcClient, wake: Wake) -> DrdynvcClient {
        let endpoint = Arc::clone(self);
        client.with_max_transport_message_size(self.carrier_limit()).with_dynamic_channel_factory(self.name, move || Channel {
            endpoint: endpoint.clone(),
            wake: wake.clone(),
            generation: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
        })
    }
}

struct Channel {
    endpoint: Arc<RelayEndpoint>,
    wake: Wake,
    generation: u64,
}

impl_as_any!(Channel);
impl DvcClientProcessor for Channel {}

impl DvcProcessor for Channel {
    // IronRDP 0.10.1 independently enforces the policy before retaining
    // fragments, even when the early close guard cannot parse a header.
    fn max_message_size(&self) -> Option<usize> {
        Some(self.endpoint.max_message)
    }

    fn channel_name(&self) -> &str {
        self.endpoint.name
    }

    fn start(&mut self, channel_id: u32) -> PduResult<Vec<DvcMessage>> {
        if !self.endpoint.try_send(RelayEvent::Opened { channel_id, generation: self.generation }) {
            // IronRDP rejects this CREATE without ending the desktop session.
            return Err(pdu_other_err!("relay unavailable"));
        }
        (self.wake)();
        Ok(Vec::new())
    }

    fn process(&mut self, channel_id: u32, payload: &[u8]) -> PduResult<Vec<DvcMessage>> {
        let generation = self.generation;
        let event = if payload.len() > self.endpoint.max_message {
            RelayEvent::Oversized { channel_id, generation, length: u32::try_from(payload.len()).unwrap_or(u32::MAX) }
        } else {
            RelayEvent::Message { channel_id, generation, data: payload.to_vec() }
        };
        self.endpoint.try_send(event);
        (self.wake)();
        Ok(Vec::new())
    }

    fn close(&mut self, channel_id: u32) {
        self.endpoint.try_send(RelayEvent::Closed { channel_id, generation: self.generation });
        (self.wake)();
    }
}

struct Payload(Vec<u8>);
impl DvcEncode for Payload {}
impl Encode for Payload {
    fn encode(&self, dst: &mut WriteCursor<'_>) -> EncodeResult<()> {
        ensure_size!(in: dst, size: self.size());
        dst.write_slice(&self.0);
        Ok(())
    }

    fn size(&self) -> usize {
        self.0.len()
    }

    fn name(&self) -> &'static str {
        "Relay message"
    }
}

impl RelayEndpoint {
    // Process at most one queue's worth per wake so input and graphics make progress.
    pub(crate) fn drain(&self, stage: &mut ActiveStage, mut write: impl FnMut(&[u8]) -> Result<(), Failure>) -> Result<(), Failure> {
        let failed = || Failure::Other("The remote desktop channel could not send a message.".into());
        for _ in 0..DEPTH {
            let Some(command) = self.try_recv() else { return Ok(()) };
            let (channel_id, generation) = command.key();
            let Some(channel) = stage.get_dvc_by_channel_id::<Channel>(channel_id) else { continue };
            if channel.processor().generation != generation {
                continue;
            }
            // This session negotiates only the TCP route (no Soft-Sync tunnels).
            let messages = match command {
                RelayCommand::Send { data, .. } => encode_dvc_messages(channel_id, vec![Box::new(Payload(data))], ChannelFlags::empty()).map_err(|_| failed())?,
                RelayCommand::Close { .. } => {
                    let client = stage.get_svc_processor_mut::<DrdynvcClient>().ok_or_else(failed)?;
                    vec![client.close_channel(channel_id).ok_or_else(failed)?]
                }
            };
            let frame = stage.encode_dvc_messages(messages).map_err(|_| failed())?;
            write(&frame)?;
        }
        let q = lock(&self.queues);
        if !q.commands.is_empty() {
            q.interrupt();
        }
        Ok(())
    }
}

const PREFIX: usize = 9;

impl RelayEndpoint {
    fn carrier_limit(&self) -> usize {
        self.max_message.max(ironrdp_svc::CHANNEL_CHUNK_LENGTH).saturating_add(PREFIX)
    }
}

/// Notify the viewer and close just the opening before IronRDP rejects an
/// oversize declaration as a session error. Inspect the same DRDYNVC PDU first, including
/// when split across static channel chunks. RDP8 Lite limits each decompressed
/// fragment to 8192 bytes. The session never negotiates SVC bulk compression.
pub(crate) struct ReassemblyGuard {
    static_id: u16,
    pub(crate) endpoint: Arc<RelayEndpoint>,
    partial: Option<Vec<u8>>,
}

impl ReassemblyGuard {
    pub(crate) fn new(static_id: u16, endpoint: Arc<RelayEndpoint>) -> Self {
        Self { static_id, endpoint, partial: None }
    }

    /// True means send the local close before the stage handles the final
    /// chunk. IronRDP then discards this and subsequent in-flight fragments.
    pub(crate) fn check(&mut self, stage: &ActiveStage, action: Action, frame: &[u8]) -> Result<bool, Failure> {
        if !matches!(action, Action::X224) {
            return Ok(false);
        }
        let Ok(ctx) = mcs::decode_send_data_indication(frame) else { return Ok(false) };
        if ctx.channel_id != self.static_id {
            return Ok(false);
        }
        let invalid = || Failure::Other("Invalid remote desktop channel framing.".into());
        let mut cursor = ReadCursor::new(ctx.user_data);
        let header: ChannelPduHeader = decode_cursor(&mut cursor).map_err(|_| invalid())?;
        // A command byte, plus at most two 4-byte fields (ID and length).
        // Save only that prefix. IronRDP validates the full chunk sequence
        // against header.length when SVC compression is disabled.
        let limit = self.endpoint.carrier_limit();
        if header.length as usize > limit || header.flags.contains(ChannelControlFlags::PACKET_COMPRESSED) {
            return Err(invalid());
        }
        let fragmented = self.partial.is_some() || header.flags.contains(ChannelControlFlags::FLAG_FIRST);
        let mut prefix = self.partial.take().unwrap_or_default();
        let chunk = cursor.remaining();
        prefix.extend_from_slice(&chunk[..chunk.len().min(PREFIX - prefix.len())]);
        if fragmented && !header.flags.contains(ChannelControlFlags::FLAG_LAST) {
            self.partial = Some(prefix);
            return Ok(false);
        }
        let Ok(DrdynvcServerPdu::Data(data)) = decode(&prefix) else { return Ok(false) };
        let channel_id = data.channel_id();
        let Some(channel) = stage.get_dvc_by_channel_id::<Channel>(channel_id) else { return Ok(false) };
        let length = match data {
            DrdynvcDataPdu::DataFirst(first) => first.length(),
            DrdynvcDataPdu::DataFirstCompressed(first) => first.length(),
            _ => return Ok(false),
        };
        if length as usize <= self.endpoint.max_message {
            return Ok(false);
        }
        self.endpoint.try_send(RelayEvent::Oversized { channel_id, generation: channel.processor().generation, length });
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
