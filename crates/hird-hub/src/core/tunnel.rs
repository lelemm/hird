//! Common target-side setup for tunnels. The daemon assigns the stream id, so
//! the compression choice stays with the request until its answer arrives.

use hird_protocol::methods::TunnelOpen;
use hird_protocol::{StreamId, TargetId, TunnelOpenParams};

use super::{ClientKey, Conn, Core, ErrorCode, ErrorObject, Pending, RpcId, Target, Value, err};

#[derive(Debug)]
pub(super) enum TunnelOwner {
    Preview { socket: u64 },
    Attach { client: ClientKey, id: RpcId },
    /// A desktop's session (docs/18-desktop.md): opaque, RDP inside TLS.
    Desktop { desktop: hird_protocol::attach::DesktopRef, attempt: u64 },
}

impl Core {
    /// Queue a tunnel on the existing link. Set `params.opaque` for already
    /// encrypted bytes (P697). As for `send`, the caller flushes the target.
    pub(super) fn open_tunnel(&mut self, target: &TargetId, params: &TunnelOpenParams, owner: TunnelOwner) -> bool {
        self.send::<TunnelOpen>(target, params, Pending::TunnelOpen { owner, opaque: params.opaque })
    }

    pub(super) fn tunnel_opened(&mut self, target: &TargetId, owner: TunnelOwner, opaque: bool, outcome: Result<Value, ErrorObject>) {
        let opened = outcome.and_then(|wire| self.decode_typed::<TunnelOpen>(target, wire)).and_then(|opened| {
            let conn = self.targets.get_mut(target).and_then(Target::ready_conn)
                .ok_or_else(|| err(ErrorCode::TargetOffline, "target offline"))?;
            conn.session.open_stream(opened.stream, opened.initial_credit)
                .map_err(|e| err(ErrorCode::InternalError, e.to_string()))?;
            conn.opaque.set_opaque(opened.stream, opaque);
            Ok(opened)
        });
        match owner {
            TunnelOwner::Preview { socket } => self.preview_opened(target, socket, opened),
            TunnelOwner::Attach { client, id } => self.attach_tunnel_opened(target, client, id, opened),
            TunnelOwner::Desktop { desktop, attempt } => self.desktop_tunnel_opened(target, &desktop, attempt, opened),
        }
    }
}

impl Conn {
    /// Release the stream on either local or remote close.
    pub(super) fn cancel_tunnel(&mut self, stream: StreamId) {
        self.session.cancel_stream(stream);
        self.opaque.set_opaque(stream, false);
    }
}
