//! The window's one connection: to the hub, over the attach protocol.

use hird_protocol::StreamId;
use hird_protocol::rpc::Message;

/// A bidirectional, non-blocking channel of attach-protocol messages to the hub
/// (`hird_protocol::attach`). The real implementation is the hub client; tests and `--demo`
/// use [`crate::demo::DemoHub`].
///
/// Neither operation may block: `send` queues, `poll` returns what has already arrived.
pub trait HubLink {
    /// Queue a message for the hub.
    fn send(&mut self, message: Message);
    /// The next message from the hub, if one has arrived.
    fn poll(&mut self) -> Option<Message>;
    /// Queue raw bytes on a data stream (terminal input, docs/13-terminal.md). Links without
    /// data streams drop them.
    fn send_data(&mut self, _stream: StreamId, _bytes: Vec<u8>) {}
    /// Install the private relay endpoint on the attach reader before granting credit: the
    /// observer, or with `calls` (a confirmed calls grant) the calls preflight.
    fn start_relay(&mut self, _stream: StreamId, _calls: bool) -> bool {
        false
    }
    fn stop_relay(&mut self, _stream: StreamId) {}
    fn relay_view(&mut self, _stream: StreamId) -> Option<crate::desktop_relay::RelayView> {
        None
    }
    /// The user's consent, on this device, to use it for Teams calls (P726). Stored by the
    /// window beside its device-local files, never on the hub. `None` while the stored
    /// choice is still being read (off the UI thread); a link with no store answers `Some(false)`.
    fn teams_consent(&mut self) -> Option<bool> {
        Some(false)
    }
    fn set_teams_consent(&mut self, _granted: bool) {}
    /// Enable picture fragmentation on a link that can return credit from its reader.
    fn pace_pictures(&mut self, _stream: Option<StreamId>) -> bool { false }
    /// Pace another picture stream beside the desktop's (a browser cast, P748), or stop.
    fn pace_stream(&mut self, _stream: StreamId, _on: bool) -> bool { false }
    /// The next raw data frame from the hub (terminal output), if one has arrived.
    fn poll_data(&mut self) -> Option<(StreamId, Vec<u8>)> {
        None
    }
}

/// A link that is not connected: it drops what is sent and never receives anything. Used
/// before the hub client exists, and in tests of pure state.
#[derive(Debug, Default)]
pub struct DetachedLink;

impl HubLink for DetachedLink {
    fn send(&mut self, _message: Message) {}
    fn poll(&mut self) -> Option<Message> {
        None
    }
}
