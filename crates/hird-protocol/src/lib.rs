//! # hird-protocol
//!
//! The HIRD wire protocol: the host (hub) ⇄ `hirdd` protocol of docs/03-protocol.md with the
//! mesh additions of docs/10-agent-mesh.md, and the window ⇄ hub attach protocol. Pure and
//! sans-I/O: no async runtime, no sockets, no threads, so it serves a tokio hub and a UI
//! process alike.
//!
//! | Module | What |
//! | --- | --- |
//! | [`frame`] | `u32 LE length · u8 kind · payload` encoder and incremental decoder |
//! | [`compress`] | the negotiated `0x03` DEFLATE stream around frames |
//! | [`schedule`] | two-class (control before bulk) scheduler, adaptive chunks, credit |
//! | [`rpc`] | JSON-RPC 2.0 shapes, error object and codes |
//! | [`methods`] | the method catalogue: names, directions, params and result types |
//! | [`types`] | every wire type (re-exported at the crate root) |
//! | [`dialect`] | protocol versions, negotiation, and the per-version dialect table |
//! | [`session`] | a sans-I/O host-side session: handshake, ids, dialect-driven encode/decode |
//! | [`flows`] | multi-message flows (start a thread, open a thread) over the dialect |
//! | [`attach`] | window ⇄ hub messages (`hub/*`) |
//! | [`transcription`] | which instance transcribes a dictation (shared by hub and window) |
//! | [`codegen`] | schema snapshot, schema hash, TypeScript generation |
//!
//! Forward compatibility: unknown fields are ignored; unknown enum values, capabilities,
//! item kinds, and union variants are preserved and round-trip. Nothing outside
//! [`dialect`] can read a protocol version number.

// The `Capability` open enum has grown past the default macro recursion limit of `json_schema!`.
#![recursion_limit = "256"]

mod macros;

pub mod adpcm;
pub mod attach;
pub mod codegen;
pub mod compress;
pub mod dialect;
pub mod dialog_tree;
pub mod flows;
pub mod frame;
pub mod message_chunks;
pub mod opus_stream;
pub mod methods;
pub mod rpc;
pub mod schedule;
pub mod themes;
pub mod session;
pub mod transcription;
pub mod types;
pub mod wire_stats;

pub use types::*;
