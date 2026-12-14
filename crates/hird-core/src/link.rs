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
    /// Install the private observer on the attach reader before granting credit.
    fn start_relay(&mut self, _stream: StreamId) -> bool {
        false
    }
    fn stop_relay(&mut self, _stream: StreamId) {}
    fn relay_status(&mut self, _stream: StreamId) -> Option<String> {
        None
    }
    /// Enable picture fragmentation on a link that can return credit from its reader.
    fn pace_pictures(&mut self, _stream: Option<StreamId>) -> bool { false }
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
