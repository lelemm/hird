//! Negotiated stream compression: the `0x03` frame (docs/03-protocol.md#compressed-frames).
//!
//! The client offers algorithms in the handshake, most preferred first (`compression: ["zstd",
//! "deflate"]`); the server confirms the first one it supports (`compression: "zstd"`). After
//! that a sender may wrap the frames it writes in `0x03` frames. The payloads of all `0x03`
//! frames in one direction are **one** compressed stream whose window lives exactly as long as
//! the connection, so keys, ids and thread ids repeated across messages cost almost nothing.
//! Each payload ends with a flush, so every `0x03` frame decompresses to whole `0x01` / `0x02`
//! frames, which then go through the ordinary decoder in wire order. Plain frames stay legal at
//! any time.
//!
//! - **zstd-d1**: zstd with the built-in dictionary [`D1`] (64 KiB trained on real HIRD
//!   traffic), so the first kilobytes of every connection — the hello, the first pages —
//!   compress as well as the rest. Preferred.
//! - **zstd**: the same without a dictionary, for a `hirdd` whose Node cannot load one.
//!   For both, one zstd frame per direction that never ends; each payload ends with
//!   `ZSTD_e_flush`. The sender's [`Tuning`] depends on its role, so that a hub's end of
//!   every connection stays under 1 MiB; a decoder refuses windows above its limit.
//! - **deflate**: raw DEFLATE (RFC 1951) at level 1 with its 32 KiB window; each payload ends
//!   with a sync flush whose `00 00 FF FF` tail is left off and put back by the receiver.
//!
//! Frames that carry a secret ([`stays_plain`]) are never put into the shared context: they
//! travel as plain frames, so attacker-influenced content compressed beside them cannot reveal
//! them through the compressed length.
//!
//! Sans-I/O, like [`crate::frame`]: [`Encoder::encode`] appends to a buffer and [`Decoder`]
//! accepts bytes in arbitrary chunks. A reconnect builds new ones: nothing survives the
//! connection.

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use zstd::stream::raw::{CParameter, DParameter, InBuffer, Operation, OutBuffer};

use crate::StreamId;
use crate::frame::{Frame, FrameDecoder, FrameError, KIND_COMPRESSED, KIND_DATA, KIND_MESSAGE, LENGTH_PREFIX, MAX_FRAME_LEN, Outer};

/// A compression algorithm this build speaks. The name is the whole agreement: a new
/// dictionary is a new name (`zstd-d2`), never a version field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Algorithm {
    /// Zstandard with the built-in dictionary [`D1`], preferred.
    ZstdD1,
    /// Zstandard without a dictionary.
    Zstd,
    /// Raw DEFLATE, the fallback (every Node has it).
    Deflate,
}

impl Algorithm {
    /// Its name in the handshake.
    pub const fn name(self) -> &'static str {
        match self {
            Self::ZstdD1 => "zstd-d1",
            Self::Zstd => "zstd",
            Self::Deflate => "deflate",
        }
    }

    /// The algorithm a handshake name stands for, if this build speaks it.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "zstd-d1" => Some(Self::ZstdD1),
            "zstd" => Some(Self::Zstd),
            "deflate" => Some(Self::Deflate),
            _ => None,
        }
    }
}

/// What this build offers, most preferred first.
pub const OFFER: [Algorithm; 3] = [Algorithm::ZstdD1, Algorithm::Zstd, Algorithm::Deflate];

/// The built-in zstd dictionary of `zstd-d1`: 64 KiB trained with `zstd --train-cover` on the
/// shapes of real HIRD traffic (journal events as both links carry them, index rows, attach
/// messages) with every string that is not a protocol word replaced, plus this repository's
/// docs as prose (scripts/train-zstd-dictionary.mjs). It holds no user data. The same bytes ship in `hirdd`
/// (generated `daemon/src/protocol/generated/zstd-d1.ts`). Never edited: a new dictionary
/// gets a new algorithm name.
pub static D1: &[u8] = include_bytes!("../../../protocol/zstd/d1.dict");
/// [`D1`]'s dictionary id, checked on load and carried in every zstd frame header.
pub const D1_ID: u32 = 463_308_041;

/// The checked dictionary: zstd's magic, [`D1_ID`] and 64 KiB. `None` means a broken build.
fn d1() -> Option<&'static [u8]> {
    let id = D1.get(4..8).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    (D1.len() == 64 * 1024 && D1.starts_with(&[0x37, 0xa4, 0x30, 0xec]) && id == Some(D1_ID)).then_some(D1)
}

/// How a sender tunes zstd. The window decides the receiver's memory, so it follows the
/// receiver: a hub's end of every connection stays under 1 MiB (window 64 KiB or less makes
/// zstd shrink its block buffers too).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tuning {
    /// zstd level.
    pub level: i32,
    /// `log2` of the window.
    pub window_log: u32,
    /// `log2` of the hash table.
    pub hash_log: u32,
    /// `log2` of the chain table.
    pub chain_log: u32,
}

/// `hirdd` toward the hub (mirrored in the daemon): most of the target link's bytes.
/// 128 KiB window: the hub's decoder needs about 600 KiB.
pub const DAEMON_TO_HUB: Tuning = Tuning { level: 3, window_log: 17, hash_log: 16, chain_log: 15 };
/// The hub toward a target: requests, small. About 260 KiB.
pub const HUB_TO_TARGET: Tuning = Tuning { level: 1, window_log: 15, hash_log: 12, chain_log: 12 };
/// The hub toward a window or phone: most of the attach link's bytes. About 1 MiB. A 128 KiB
/// window keeps a re-sent large item (an opened thread's tool output) in reach: on the phone
/// test, opening such a thread cost 2.1 KB against 3.3 KB with 64 KiB. Level 3 (owner's goal of
/// at least 90 %): 256 KiB more than level 2, and about 11 % fewer bytes on the phone test.
pub const HUB_TO_CLIENT: Tuning = Tuning { level: 3, window_log: 17, hash_log: 14, chain_log: 14 };
/// A window or phone toward the hub: requests, small. The hub's decoder needs about 160 KiB.
pub const CLIENT_TO_HUB: Tuning = Tuning { level: 1, window_log: 14, hash_log: 12, chain_log: 12 };
/// The largest window a hub accepts (128 KiB): bounds its decoders.
pub const HUB_WINDOW_LOG_MAX: u32 = 17;

/// The offer as handshake names.
pub fn offer() -> Vec<String> {
    OFFER.iter().map(|a| a.name().to_owned()).collect()
}

/// The server's choice: the first offered name this build speaks.
pub fn choose<S: AsRef<str>>(offered: &[S]) -> Option<Algorithm> {
    offered.iter().find_map(|name| Algorithm::parse(name.as_ref()))
}

/// The largest zstd window a window, phone or `hirdd` accepts (1 MiB): bounds the decoder.
pub const ZSTD_WINDOW_LOG_MAX: u32 = 20;
/// One `0x03` frame never decompresses to more than one largest inner frame.
pub const MAX_INFLATED: usize = LENGTH_PREFIX + MAX_FRAME_LEN;
/// Inner frames larger than this travel plain: the compressed form of anything up to this size
/// always fits one frame, whatever the algorithm.
pub const MAX_COMPRESS_INPUT: usize = MAX_FRAME_LEN - 16 * 1024;
/// Frames written together are grouped into one `0x03` frame up to this many raw bytes, so a
/// small control message is never held back behind a large chunk in the same frame.
pub const GROUP_LIMIT: usize = 16 * 1024;
/// The deflate sync-flush marker left off every deflate payload.
pub const SYNC_TAIL: [u8; 4] = [0x00, 0x00, 0xff, 0xff];

/// Methods whose messages may carry a secret (an answer to a secret question or form field, an
/// SSH password). A message frame naming one never enters the compressed context.
pub const SECRET_METHODS: [&str; 8] = [
    "\"desktop/entraSignIn\"",
    "\"request/respond\"",
    "\"inbox/respond\"",
    "\"hub/ssh/signIn\"",
    "\"hub/desktop/answer\"",
    "\"providerInstance/signInCode\"",
    // A password or key passphrase for the add session.
    "\"hub/tailnet/add\"",
    // The per-target tailnet secret (docs/decisions/tailnet-hub-secret.md).
    "\"tailnet/enroll\"",
];

fn data_stream(frame: &[u8]) -> Option<StreamId> {
    if frame.get(LENGTH_PREFIX) != Some(&KIND_DATA) {
        return None;
    }
    let id = frame.get(LENGTH_PREFIX + 1..LENGTH_PREFIX + 5)?;
    Some(StreamId(u32::from_le_bytes(id.try_into().ok()?)))
}

/// Whether an encoded frame must travel plain: a JSON message that names a
/// [`SECRET_METHODS`] method anywhere (a routed `hub/request` names it in its params), or a
/// fragment of an oversized JSON message (data stream `0`, docs/03-protocol.md#oversized-json-messages):
/// a fragment cannot be told apart from its message's method, and such messages are rare. A
/// false positive only costs compression.
pub fn stays_plain(frame: &[u8]) -> bool {
    if frame.get(LENGTH_PREFIX) != Some(&KIND_MESSAGE) {
        return data_stream(frame) == Some(StreamId(0));
    }
    let payload = &frame[LENGTH_PREFIX + 1..];
    // Not text: cannot tell, so keep it out of the context. Replies have no method name:
    // match the Entra result even in a routed envelope.
    std::str::from_utf8(payload).is_err()
        || aad_nonce_finder().find(payload).is_some()
        || secret_finders().iter().any(|m| m.find(payload).is_some())
}

/// `"aadNonce"`, the Entra result's field, as a vectorised substring search built once.
fn aad_nonce_finder() -> &'static memchr::memmem::Finder<'static> {
    static FINDER: std::sync::OnceLock<memchr::memmem::Finder<'static>> = std::sync::OnceLock::new();
    FINDER.get_or_init(|| memchr::memmem::Finder::new(b"\"aadNonce\""))
}

/// [`SECRET_METHODS`] as vectorised substring searches, built once: every frame a sender
/// writes is searched, so a plain `str::contains` per method was a visible part of the cost.
fn secret_finders() -> &'static [memchr::memmem::Finder<'static>; SECRET_METHODS.len()] {
    static FINDERS: std::sync::OnceLock<[memchr::memmem::Finder<'static>; SECRET_METHODS.len()]> = std::sync::OnceLock::new();
    FINDERS.get_or_init(|| SECRET_METHODS.map(|m| memchr::memmem::Finder::new(m.as_bytes())))
}

/// Data streams that bypass compression on one outbound link (P697). A queued
/// writer can make this decision before enqueueing, while the stream is still open.
#[derive(Debug, Default)]
pub struct OpaqueStreams(std::collections::HashSet<StreamId>);

impl OpaqueStreams {
    /// Mark on open, clear on close before the id can be reused.
    pub fn set_opaque(&mut self, stream: StreamId, opaque: bool) {
        if opaque {
            self.0.insert(stream);
        } else {
            self.0.remove(&stream);
        }
    }

    /// Whether this complete encoded frame belongs to an opaque stream.
    pub fn contains_frame(&self, frame: &[u8]) -> bool {
        !self.0.is_empty() && data_stream(frame).is_some_and(|id| self.0.contains(&id))
    }
}

enum Deflater {
    Zstd(Box<zstd::stream::raw::Encoder<'static>>),
    Deflate(Box<Compress>),
}

/// The dictionary prepared once per process and level (1 to 3), shared by every connection:
/// 110, 206 and 462 KiB. The level of a prepared dictionary is the level of the stream.
fn prepared_encoder_dictionary(level: i32) -> Option<&'static zstd::dict::EncoderDictionary<'static>> {
    use std::sync::OnceLock;
    static LEVELS: [OnceLock<Option<zstd::dict::EncoderDictionary<'static>>>; 3] = [OnceLock::new(), OnceLock::new(), OnceLock::new()];
    let level = level.clamp(1, 3);
    let index = usize::try_from(level - 1).unwrap_or(0);
    LEVELS[index].get_or_init(|| d1().map(|d| zstd::dict::EncoderDictionary::copy(d, level))).as_ref()
}

fn prepared_decoder_dictionary() -> Option<&'static zstd::dict::DecoderDictionary<'static>> {
    static DICT: std::sync::OnceLock<Option<zstd::dict::DecoderDictionary<'static>>> = std::sync::OnceLock::new();
    DICT.get_or_init(|| d1().map(zstd::dict::DecoderDictionary::new)).as_ref()
}

/// Wraps complete encoded frames in `0x03` frames. One per connection and direction; the
/// compressor's state is created on first use.
pub struct Encoder {
    algorithm: Algorithm,
    tuning: Tuning,
    engine: Option<Deflater>,
    opaque: OpaqueStreams,
}

impl std::fmt::Debug for Encoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Encoder").field("algorithm", &self.algorithm).field("started", &self.engine.is_some()).finish()
    }
}

impl Encoder {
    /// A fresh stream, tuned for the sender's role ([`HUB_TO_CLIENT`], …).
    pub fn new(algorithm: Algorithm, tuning: Tuning) -> Self {
        Self { algorithm, tuning, engine: None, opaque: OpaqueStreams::default() }
    }

    /// Bypass compression for data on this stream until cleared at close.
    pub fn set_opaque(&mut self, stream: StreamId, opaque: bool) {
        self.opaque.set_opaque(stream, opaque);
    }

    /// The negotiated algorithm.
    pub fn algorithm(&self) -> Algorithm {
        self.algorithm
    }

    /// Appends the wire form of `frames` — a sequence of complete encoded `0x01` / `0x02`
    /// frames, in the order they must arrive — to `out`. Consecutive frames share a `0x03`
    /// frame up to [`GROUP_LIMIT`] raw bytes; a frame above [`MAX_COMPRESS_INPUT`], or one that
    /// [`stays_plain`] or belongs to an opaque stream, is copied plain in its place. Fails only when `frames` is not whole
    /// frames or the compressor misbehaves; the stream is then unusable and the connection
    /// must close.
    pub fn encode(&mut self, frames: &[u8], out: &mut Vec<u8>) -> Result<(), FrameError> {
        let mut group = 0..0;
        let mut at = 0;
        while at < frames.len() {
            let len = frames
                .get(at..at + LENGTH_PREFIX)
                .map(|p| u32::from_le_bytes([p[0], p[1], p[2], p[3]]) as usize)
                .ok_or(FrameError::InvalidCompressed("not whole frames"))?;
            let end = at + LENGTH_PREFIX + len;
            if len == 0 || end > frames.len() {
                return Err(FrameError::InvalidCompressed("not whole frames"));
            }
            let size = end - at;
            let frame = &frames[at..end];
            if size > MAX_COMPRESS_INPUT || stays_plain(frame) || self.opaque.contains_frame(frame) {
                self.compress(&frames[group.clone()], out)?;
                out.extend_from_slice(&frames[at..end]);
                group = end..end;
            } else if !group.is_empty() && group.len() + size > GROUP_LIMIT {
                self.compress(&frames[group.clone()], out)?;
                group = at..end;
            } else {
                if group.is_empty() {
                    group = at..at;
                }
                group.end = end;
            }
            at = end;
        }
        self.compress(&frames[group], out)
    }

    /// Appends one `0x03` frame holding `raw`.
    fn compress(&mut self, raw: &[u8], out: &mut Vec<u8>) -> Result<(), FrameError> {
        if raw.is_empty() {
            return Ok(());
        }
        let header = out.len();
        out.extend_from_slice(&[0; LENGTH_PREFIX + 1]);
        // Room for the whole output at once: the worst case plus headers and the flush.
        out.reserve(raw.len() + raw.len() / 16 + 256);
        let engine = match &mut self.engine {
            Some(engine) => engine,
            None => self.engine.insert(Self::start(self.algorithm, self.tuning)?),
        };
        match engine {
            Deflater::Deflate(deflate) => {
                deflate_into(deflate, raw, out)?;
                if !out.ends_with(&SYNC_TAIL) || out.len() < header + LENGTH_PREFIX + 1 + SYNC_TAIL.len() {
                    return Err(FrameError::InvalidCompressed("deflate did not end with a sync flush"));
                }
                out.truncate(out.len() - SYNC_TAIL.len());
            }
            Deflater::Zstd(zstd) => zstd_into(zstd, raw, out)?,
        }
        let len = out.len() - header - LENGTH_PREFIX;
        if len > MAX_FRAME_LEN {
            return Err(FrameError::Oversize { len, max: MAX_FRAME_LEN });
        }
        let len = u32::try_from(len).map_err(|_| FrameError::Oversize { len, max: MAX_FRAME_LEN })?;
        out[header..header + LENGTH_PREFIX].copy_from_slice(&len.to_le_bytes());
        out[header + LENGTH_PREFIX] = KIND_COMPRESSED;
        Ok(())
    }

    fn start(algorithm: Algorithm, tuning: Tuning) -> Result<Deflater, FrameError> {
        let failed = |_| FrameError::InvalidCompressed("zstd could not start");
        let mut zstd = match algorithm {
            Algorithm::Deflate => return Ok(Deflater::Deflate(Box::new(Compress::new(Compression::fast(), false)))),
            Algorithm::Zstd => zstd::stream::raw::Encoder::new(tuning.level).map_err(failed)?,
            Algorithm::ZstdD1 => {
                let dictionary = prepared_encoder_dictionary(tuning.level).ok_or(FrameError::InvalidCompressed("the built-in dictionary is broken"))?;
                zstd::stream::raw::Encoder::with_prepared_dictionary(dictionary).map_err(failed)?
            }
        };
        zstd.set_parameter(CParameter::WindowLog(tuning.window_log)).map_err(failed)?;
        zstd.set_parameter(CParameter::HashLog(tuning.hash_log)).map_err(failed)?;
        zstd.set_parameter(CParameter::ChainLog(tuning.chain_log)).map_err(failed)?;
        zstd.set_parameter(CParameter::ChecksumFlag(false)).map_err(failed)?;
        zstd.set_parameter(CParameter::ContentSizeFlag(false)).map_err(failed)?;
        Ok(Deflater::Zstd(Box::new(zstd)))
    }
}

/// Makes sure `out` has spare room for the next step.
fn room(out: &mut Vec<u8>) {
    if out.len() == out.capacity() {
        out.reserve(64 * 1024);
    }
}

/// Bytes a stream has taken since `start`; within one call's input, so it fits.
fn taken(total: u64, start: u64) -> usize {
    usize::try_from(total - start).unwrap_or(usize::MAX)
}

fn deflate_into(deflate: &mut Compress, raw: &[u8], out: &mut Vec<u8>) -> Result<(), FrameError> {
    let start = deflate.total_in();
    loop {
        let consumed = taken(deflate.total_in(), start);
        let status = deflate
            .compress_vec(&raw[consumed..], out, FlushCompress::Sync)
            .map_err(|_| FrameError::InvalidCompressed("deflate failed"))?;
        let consumed = taken(deflate.total_in(), start);
        // Done once all input is in and the flush did not stop for lack of room.
        if consumed == raw.len() && out.len() < out.capacity() {
            return Ok(());
        }
        if status == Status::StreamEnd {
            return Err(FrameError::InvalidCompressed("deflate ended the stream"));
        }
        room(out);
    }
}

fn zstd_into(zstd: &mut zstd::stream::raw::Encoder<'static>, raw: &[u8], out: &mut Vec<u8>) -> Result<(), FrameError> {
    let failed = |_| FrameError::InvalidCompressed("zstd failed");
    let mut input = InBuffer::around(raw);
    while input.pos() < raw.len() {
        room(out);
        let at = out.len();
        let mut output = OutBuffer::around_pos(out, at);
        zstd.run(&mut input, &mut output).map_err(failed)?;
    }
    loop {
        room(out);
        let at = out.len();
        let mut output = OutBuffer::around_pos(out, at);
        if zstd.flush(&mut output).map_err(failed)? == 0 {
            return Ok(());
        }
    }
}

/// The frame decoder with optional `0x03` support: push wire bytes, take inner frames out in
/// wire order. Every error is fatal and poisons the decoder, as [`FrameDecoder`]'s do: a torn
/// or corrupt `0x03` frame never yields a partial frame.
#[derive(Debug)]
pub struct Decoder {
    outer: FrameDecoder,
    inner: FrameDecoder,
    algorithm: Option<Algorithm>,
    window_log_max: u32,
    inflate: Option<Inflate>,
    error: Option<FrameError>,
}

enum Inflater {
    Zstd(Box<zstd::stream::raw::Decoder<'static>>),
    Deflate(Box<Decompress>),
}

struct Inflate {
    engine: Inflater,
    scratch: Vec<u8>,
}

impl std::fmt::Debug for Inflate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Inflate").field("scratch", &self.scratch.capacity()).finish_non_exhaustive()
    }
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    /// A decoder that refuses `0x03` until [`Decoder::enable`].
    pub fn new() -> Self {
        Self { outer: FrameDecoder::new(), inner: FrameDecoder::new(), algorithm: None, window_log_max: ZSTD_WINDOW_LOG_MAX, inflate: None, error: None }
    }

    /// Refuses zstd windows above `2^window_log_max` (a hub: [`HUB_WINDOW_LOG_MAX`]).
    pub fn limit_window(&mut self, window_log_max: u32) {
        self.window_log_max = window_log_max.min(ZSTD_WINDOW_LOG_MAX);
    }

    /// Accepts `0x03` frames of `algorithm` from now on: this side agreed to it. Once only;
    /// a second call is ignored.
    pub fn enable(&mut self, algorithm: Algorithm) {
        self.algorithm.get_or_insert(algorithm);
    }

    /// The accepted algorithm, if any.
    pub fn algorithm(&self) -> Option<Algorithm> {
        self.algorithm
    }

    /// Appends received bytes.
    pub fn push(&mut self, bytes: &[u8]) {
        self.outer.push(bytes);
    }

    /// Bytes received but not yet returned as frames (wire bytes plus decompressed ones).
    pub fn buffered(&self) -> usize {
        self.outer.buffered() + self.inner.buffered()
    }

    /// The next complete inner frame, `Ok(None)` when more bytes are needed, or a fatal error.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, FrameError> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        match self.advance() {
            Ok(frame) => Ok(frame),
            Err(error) => {
                self.error = Some(error.clone());
                self.inflate = None;
                Err(error)
            }
        }
    }

    /// Pushes `bytes` and drains every complete frame.
    pub fn decode(&mut self, bytes: &[u8]) -> Result<Vec<Frame>, FrameError> {
        self.push(bytes);
        let mut frames = Vec::new();
        while let Some(frame) = self.next_frame()? {
            frames.push(frame);
        }
        Ok(frames)
    }

    fn advance(&mut self) -> Result<Option<Frame>, FrameError> {
        loop {
            if let Some(frame) = self.inner.next_frame()? {
                return Ok(Some(frame));
            }
            if self.inner.buffered() != 0 {
                return Err(FrameError::InvalidCompressed("a compressed frame ended inside an inner frame"));
            }
            match self.outer.next_outer(self.algorithm.is_some())? {
                None => return Ok(None),
                Some(Outer::Frame(frame)) => return Ok(Some(frame)),
                Some(Outer::Compressed(payload)) => {
                    let inflate = match &mut self.inflate {
                        Some(inflate) => inflate,
                        None => self.inflate.insert(Inflate::start(self.algorithm.unwrap_or(Algorithm::Deflate), self.window_log_max)?),
                    };
                    inflate.inflate(&payload)?;
                    self.inner.push(&inflate.scratch);
                    inflate.release();
                }
            }
        }
    }
}

const BOMB: FrameError = FrameError::InvalidCompressed("a compressed frame decompresses past the limit");
const CORRUPT: FrameError = FrameError::InvalidCompressed("corrupt compressed data");

impl Inflate {
    fn start(algorithm: Algorithm, window_log_max: u32) -> Result<Self, FrameError> {
        let failed = |_| FrameError::InvalidCompressed("zstd could not start");
        let mut zstd = match algorithm {
            Algorithm::Deflate => return Ok(Self { engine: Inflater::Deflate(Box::new(Decompress::new(false))), scratch: Vec::new() }),
            Algorithm::Zstd => zstd::stream::raw::Decoder::new().map_err(failed)?,
            Algorithm::ZstdD1 => {
                let dictionary = prepared_decoder_dictionary().ok_or(FrameError::InvalidCompressed("the built-in dictionary is broken"))?;
                zstd::stream::raw::Decoder::with_prepared_dictionary(dictionary).map_err(failed)?
            }
        };
        zstd.set_parameter(DParameter::WindowLogMax(window_log_max)).map_err(failed)?;
        let engine = Inflater::Zstd(Box::new(zstd));
        Ok(Self { engine, scratch: Vec::new() })
    }

    /// Room for the next step, never past [`MAX_INFLATED`] (+1, to see an overrun).
    fn room(&mut self) -> Result<(), FrameError> {
        if self.scratch.len() == self.scratch.capacity() {
            if self.scratch.len() > MAX_INFLATED {
                return Err(BOMB);
            }
            let grow = self.scratch.capacity().max(16 * 1024).min(MAX_INFLATED + 1 - self.scratch.len());
            self.scratch.reserve_exact(grow);
        }
        Ok(())
    }

    /// Decompresses one payload into `scratch`.
    fn inflate(&mut self, payload: &[u8]) -> Result<(), FrameError> {
        if payload.is_empty() {
            return Err(FrameError::InvalidCompressed("empty compressed frame"));
        }
        self.scratch.clear();
        match &mut self.engine {
            Inflater::Deflate(_) => {
                for part in [payload, &SYNC_TAIL[..]] {
                    self.inflate_deflate(part)?;
                }
            }
            Inflater::Zstd(_) => self.inflate_zstd(payload)?,
        }
        if self.scratch.len() > MAX_INFLATED {
            return Err(BOMB);
        }
        Ok(())
    }

    fn inflate_deflate(&mut self, part: &[u8]) -> Result<(), FrameError> {
        let start = match &self.engine {
            Inflater::Deflate(state) => state.total_in(),
            Inflater::Zstd(_) => return Err(CORRUPT),
        };
        loop {
            self.room()?;
            let Inflater::Deflate(state) = &mut self.engine else { return Err(CORRUPT) };
            let consumed = taken(state.total_in(), start);
            let status = state.decompress_vec(&part[consumed..], &mut self.scratch, FlushDecompress::Sync).map_err(|_| CORRUPT)?;
            if status == Status::StreamEnd {
                return Err(FrameError::InvalidCompressed("the compressed stream ended"));
            }
            let consumed = taken(state.total_in(), start);
            if consumed == part.len() && self.scratch.len() < self.scratch.capacity() {
                return Ok(());
            }
            if status == Status::BufError && consumed < part.len() && self.scratch.len() < self.scratch.capacity() {
                return Err(CORRUPT);
            }
        }
    }

    fn inflate_zstd(&mut self, payload: &[u8]) -> Result<(), FrameError> {
        let mut input = InBuffer::around(payload);
        loop {
            self.room()?;
            let Inflater::Zstd(zstd) = &mut self.engine else { return Err(CORRUPT) };
            let at = self.scratch.len();
            let hint = zstd.run(&mut input, &mut OutBuffer::around_pos(&mut self.scratch, at)).map_err(|_| CORRUPT)?;
            if hint == 0 {
                return Err(FrameError::InvalidCompressed("the compressed stream ended"));
            }
            if input.pos() == payload.len() && self.scratch.len() < self.scratch.capacity() {
                return Ok(());
            }
        }
    }

    /// Keeps a small scratch buffer between frames, not the largest one ever seen.
    fn release(&mut self) {
        self.scratch.clear();
        if self.scratch.capacity() > 256 * 1024 {
            self.scratch = Vec::new();
        }
    }
}

#[cfg(test)]
#[allow(clippy::cast_possible_truncation)]
mod tests {
    use super::*;
    use crate::frame::{encode_data_frame, encode_message_frame};
    use crate::types::StreamId;

    const BOTH: [Algorithm; 3] = OFFER;

    fn message(text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        encode_message_frame(text.as_bytes(), &mut out).unwrap();
        out
    }

    fn event(i: usize) -> String {
        format!(
            r#"{{"method":"thread/event","params":{{"target":"wsl-arch","threadId":"019b2c4e-aaaa-bbbb-cccc-00000000000{}","seq":{},"event":{{"type":"itemUpdated","item":{{"id":"item-{i}","kind":"agentMessage","text":"delta number {i}"}}}}}}}}"#,
            i % 7,
            1000 + i
        )
    }

    fn decoder(algorithm: Algorithm) -> Decoder {
        let mut d = Decoder::new();
        d.enable(algorithm);
        d
    }

    fn compressed_frames(wire: &[u8]) -> usize {
        let mut d = FrameDecoder::new();
        d.push(wire);
        let mut n = 0;
        while let Ok(Some(outer)) = d.next_outer(true) {
            n += usize::from(matches!(outer, Outer::Compressed(_)));
        }
        n
    }

    /// One `0x03` frame around `payload`, as a hostile or broken peer could send it.
    fn wrap(payload: &[u8]) -> Vec<u8> {
        let mut wire = ((payload.len() + 1) as u32).to_le_bytes().to_vec();
        wire.push(KIND_COMPRESSED);
        wire.extend(payload);
        wire
    }

    /// `raw` through a fresh stream of `algorithm`, flushed, tail stripped for deflate.
    fn raw_stream(algorithm: Algorithm, raw: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(raw.len() + 1024);
        match Encoder::start(algorithm, HUB_TO_CLIENT).unwrap() {
            Deflater::Deflate(mut d) => {
                deflate_into(&mut d, raw, &mut out).unwrap();
                assert!(out.ends_with(&SYNC_TAIL));
                out.truncate(out.len() - 4);
            }
            Deflater::Zstd(mut z) => zstd_into(&mut z, raw, &mut out).unwrap(),
        }
        out
    }

    #[test]
    fn negotiation_picks_the_first_offered_name_this_build_speaks() {
        assert_eq!(offer(), ["zstd-d1", "zstd", "deflate"]);
        assert_eq!(choose(&["zstd-d2", "zstd-d1"]), Some(Algorithm::ZstdD1));
        assert_eq!(choose(&["brotli", "deflate", "zstd"]), Some(Algorithm::Deflate));
        assert_eq!(choose(&["zstd", "deflate"]), Some(Algorithm::Zstd));
        assert_eq!(choose::<&str>(&[]), None);
        assert_eq!(choose(&["lz4"]), None);
    }

    #[test]
    fn round_trip() {
        for algorithm in BOTH {
            let mut enc = Encoder::new(algorithm, HUB_TO_CLIENT);
            let raw = message(&event(1));
            let mut wire = Vec::new();
            enc.encode(&raw, &mut wire).unwrap();
            assert_eq!(wire[LENGTH_PREFIX], KIND_COMPRESSED);
            assert_eq!(decoder(algorithm).decode(&wire).unwrap(), vec![Frame::Message(event(1).into_bytes())]);
        }
    }

    #[test]
    fn the_deflate_tail_is_stripped() {
        let mut wire = Vec::new();
        Encoder::new(Algorithm::Deflate, HUB_TO_CLIENT).encode(&message(&event(1)), &mut wire).unwrap();
        assert!(!wire.ends_with(&SYNC_TAIL));
    }

    #[test]
    fn many_messages_share_the_window() {
        for algorithm in BOTH {
            let mut enc = Encoder::new(algorithm, HUB_TO_CLIENT);
            let mut dec = decoder(algorithm);
            let (mut raw_total, mut wire_total) = (0, 0);
            for i in 0..500 {
                let raw = message(&event(i));
                let mut wire = Vec::new();
                enc.encode(&raw, &mut wire).unwrap();
                raw_total += raw.len();
                wire_total += wire.len();
                // Split anywhere: one byte at a time.
                let mut got = Vec::new();
                for b in &wire {
                    got.extend(dec.decode(std::slice::from_ref(b)).unwrap());
                }
                assert_eq!(got, vec![Frame::Message(event(i).into_bytes())]);
            }
            assert!(wire_total * 4 < raw_total, "{algorithm:?}: {wire_total} of {raw_total} bytes");
        }
    }

    #[test]
    fn plain_and_compressed_frames_interleave_in_wire_order() {
        for algorithm in BOTH {
            let mut enc = Encoder::new(algorithm, HUB_TO_CLIENT);
            let mut wire = Vec::new();
            wire.extend(message("plain-1"));
            enc.encode(&[message("c-1"), message("c-2")].concat(), &mut wire).unwrap();
            encode_data_frame(StreamId(7), b"plain-data", &mut wire).unwrap();
            let mut data = Vec::new();
            encode_data_frame(StreamId(9), b"compressed-data", &mut data).unwrap();
            enc.encode(&data, &mut wire).unwrap();
            wire.extend(message("plain-2"));
            let got = decoder(algorithm).decode(&wire).unwrap();
            assert_eq!(
                got,
                vec![
                    Frame::Message(b"plain-1".to_vec()),
                    Frame::Message(b"c-1".to_vec()),
                    Frame::Message(b"c-2".to_vec()),
                    Frame::Data { stream: StreamId(7), bytes: b"plain-data".to_vec() },
                    Frame::Data { stream: StreamId(9), bytes: b"compressed-data".to_vec() },
                    Frame::Message(b"plain-2".to_vec()),
                ]
            );
        }
    }

    #[test]
    fn opaque_data_interleaves_without_entering_the_context_until_id_reuse() {
        let mut tunnel = Vec::new();
        encode_data_frame(StreamId(257), b"encrypted", &mut tunnel).unwrap();
        let mut ordinary = Vec::new();
        encode_data_frame(StreamId(1), b"preview", &mut ordinary).unwrap();
        let before = message(&event(1));
        let after = [ordinary, message(&event(2))].concat();
        let raw = [before.clone(), tunnel.clone(), after.clone()].concat();
        for algorithm in BOTH {
            let mut enc = Encoder::new(algorithm, HUB_TO_TARGET);
            enc.set_opaque(StreamId(257), true);
            let mut wire = Vec::new();
            enc.encode(&raw, &mut wire).unwrap();
            enc.set_opaque(StreamId(257), false);
            enc.encode(&tunnel, &mut wire).unwrap();

            // Identical compressor output to writing the plain frame by hand.
            let mut reference = Encoder::new(algorithm, HUB_TO_TARGET);
            let mut expected = Vec::new();
            reference.encode(&before, &mut expected).unwrap();
            expected.extend_from_slice(&tunnel);
            reference.encode(&after, &mut expected).unwrap();
            reference.encode(&tunnel, &mut expected).unwrap();
            assert_eq!(wire, expected);
            assert_eq!(decoder(algorithm).decode(&wire).unwrap(), FrameDecoder::new().decode(&[raw.clone(), tunnel.clone()].concat()).unwrap());
        }
    }

    #[test]
    #[ignore = "on-demand link traffic measurement (P697)"]
    fn json_with_interleaved_tunnel() {
        // Count only framed JSON, flushing each event separately. The same
        // 64 x 16 KiB tunnel chunks are used in both interleaved runs.
        let mut chunks = Vec::new();
        for noise in noise_bytes(1024 * 1024).chunks(16 * 1024) {
            let mut frame = Vec::new();
            encode_data_frame(StreamId(7), noise, &mut frame).unwrap();
            chunks.push(frame);
        }
        for algorithm in BOTH {
            for (label, interleave, opaque) in [("JSON only", false, false), ("compressed tunnel", true, false), ("opaque tunnel", true, true)] {
                let mut enc = Encoder::new(algorithm, DAEMON_TO_HUB);
                enc.set_opaque(StreamId(7), opaque);
                let (mut raw, mut encoded) = (0, 0);
                let mut wire = Vec::new();
                for (i, chunk) in chunks.iter().enumerate() {
                    if interleave {
                        enc.encode(chunk, &mut wire).unwrap();
                    }
                    let json = message(&event(i));
                    raw += json.len();
                    wire.clear();
                    enc.encode(&json, &mut wire).unwrap();
                    encoded += wire.len();
                    wire.clear();
                }
                eprintln!("{algorithm:?} {label}: {encoded}/{raw} JSON bytes ({:.2}%)", 100.0 * encoded as f64 / raw as f64);
            }
        }
    }

    #[test]
    fn secrets_stay_out_of_the_shared_context() {
        let secret = message(r#"{"id":4,"method":"request/respond","params":{"answer":{"text":"hunter2"}}}"#);
        let routed = message(r#"{"id":5,"method":"hub/request","params":{"method":"inbox/respond","params":{}}}"#);
        let password = message(r#"{"id":6,"method":"hub/ssh/signIn","params":{"password":"pw"}}"#);
        assert!(stays_plain(&message(r#"{"id":7,"method":"desktop/entraSignIn"}"#)));
        assert!(stays_plain(&message(r#"{"id":7,"method":"tailnet/enroll","params":{"hub":{"secret":"00"}}}"#)));
        assert!(stays_plain(&message(r#"{"id":7,"method":"hub/tailnet/add","params":{"password":"pw"}}"#)));
        assert!(stays_plain(&message(r#"{"id":7,"result":{"aadNonce":"private"}}"#)));
        assert!(stays_plain(&secret) && stays_plain(&routed) && stays_plain(&password));
        // A fragment of an oversized message (stream 0) cannot be told apart from its method:
        // it stays plain; an ordinary data stream does not.
        let mut fragment = Vec::new();
        crate::frame::encode_data_frame(crate::types::StreamId(0), b"\x00partial secret", &mut fragment).unwrap();
        let mut upload = Vec::new();
        crate::frame::encode_data_frame(crate::types::StreamId(7), b"bytes", &mut upload).unwrap();
        assert!(stays_plain(&fragment) && !stays_plain(&upload));
        assert!(!stays_plain(&message(&event(1))));
        for algorithm in BOTH {
            let mut wire = Vec::new();
            let raw = [message(&event(1)), secret.clone(), message(&event(2)), routed.clone(), password.clone()].concat();
            Encoder::new(algorithm, HUB_TO_CLIENT).encode(&raw, &mut wire).unwrap();
            // The secrets are plain, in place.
            assert!(wire.windows(7).any(|w| w == b"hunter2"));
            assert!(wire.windows(secret.len()).any(|w| w == secret));
            assert_eq!(compressed_frames(&wire), 2);
            let got = decoder(algorithm).decode(&wire).unwrap();
            assert_eq!(got.len(), 5);
            assert_eq!(got[1], Frame::Message(secret[5..].to_vec()));
        }
    }

    /// [`stays_plain`] as it was before its search was vectorised, kept as the reference.
    fn stays_plain_reference(frame: &[u8]) -> bool {
        if frame.get(LENGTH_PREFIX) == Some(&KIND_DATA) {
            return frame.get(LENGTH_PREFIX + 1..LENGTH_PREFIX + 5) == Some(&[0, 0, 0, 0][..]);
        }
        if frame.get(LENGTH_PREFIX) != Some(&KIND_MESSAGE) {
            return false;
        }
        match std::str::from_utf8(&frame[LENGTH_PREFIX + 1..]) {
            Ok(text) => text.contains("\"aadNonce\"") || SECRET_METHODS.iter().any(|m| text.contains(m)),
            Err(_) => true,
        }
    }

    proptest::proptest! {
        #[test]
        fn stays_plain_matches_the_reference(
            before in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..64),
            ascii in "[a-z\"/{}:,]{0,40}",
            method in 0..6usize,
            cut in 0..20usize,
            after in "[a-zé\"/{}:,]{0,40}",
            kind in proptest::sample::select(vec![KIND_MESSAGE, KIND_DATA, KIND_COMPRESSED, 0x7f]),
        ) {
            // A whole method, a cut-off one, or none, between text and possibly invalid bytes.
            let needles: Vec<&str> = SECRET_METHODS.iter().copied().chain(["\"aadNonce\""]).collect();
            let needle = needles.get(method).map_or("", |m| &m[..m.len().saturating_sub(cut % 3)]);
            for payload in [
                [ascii.as_bytes(), needle.as_bytes(), after.as_bytes()].concat(),
                [&before[..], needle.as_bytes(), after.as_bytes()].concat(),
                [needle.as_bytes(), &before[..]].concat(),
            ] {
                let mut frame = vec![0; LENGTH_PREFIX];
                frame.push(kind);
                frame.extend_from_slice(&payload);
                proptest::prop_assert_eq!(stays_plain(&frame), stays_plain_reference(&frame));
            }
        }
    }

    #[test]
    fn groups_stay_small_and_large_frames_go_plain() {
        for algorithm in BOTH {
            let mut enc = Encoder::new(algorithm, HUB_TO_CLIENT);
            let small: Vec<Vec<u8>> = (0..40).map(|i| message(&format!("{}{}", "x".repeat(1000), i))).collect();
            let big = message(&"y".repeat(MAX_COMPRESS_INPUT));
            let mut raw = small.concat();
            raw.extend(&big);
            raw.extend(message("after"));
            let mut wire = Vec::new();
            enc.encode(&raw, &mut wire).unwrap();
            // 40 KB of small frames need at least three groups; the big frame is plain.
            assert!(compressed_frames(&wire) >= 4);
            let got = decoder(algorithm).decode(&wire).unwrap();
            assert_eq!(got.len(), 42);
            assert_eq!(got[40], Frame::Message("y".repeat(MAX_COMPRESS_INPUT).into_bytes()));
            assert_eq!(got[41], Frame::Message(b"after".to_vec()));
        }
    }

    fn noise_bytes(len: usize) -> Vec<u8> {
        let mut x: u32 = 1;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect()
    }

    #[test]
    fn incompressible_frames_still_fit() {
        let noise = noise_bytes(MAX_COMPRESS_INPUT - 9);
        let mut raw = Vec::new();
        encode_data_frame(StreamId(3), &noise, &mut raw).unwrap();
        assert_eq!(raw.len(), MAX_COMPRESS_INPUT);
        for algorithm in BOTH {
            let mut wire = Vec::new();
            Encoder::new(algorithm, HUB_TO_CLIENT).encode(&raw, &mut wire).unwrap();
            assert_eq!(compressed_frames(&wire), 1);
            assert_eq!(decoder(algorithm).decode(&wire).unwrap(), vec![Frame::Data { stream: StreamId(3), bytes: noise.clone() }]);
        }
    }

    #[test]
    fn a_compressed_frame_is_refused_unless_agreed() {
        let mut wire = Vec::new();
        Encoder::new(Algorithm::Zstd, HUB_TO_CLIENT).encode(&message("hi"), &mut wire).unwrap();
        assert_eq!(Decoder::new().decode(&wire).unwrap_err(), FrameError::UnknownKind(KIND_COMPRESSED));
        // The plain decoder never knows the kind.
        assert_eq!(FrameDecoder::new().decode(&wire).unwrap_err(), FrameError::UnknownKind(KIND_COMPRESSED));
        // Nor does a decoder of the other algorithm read it.
        assert!(decoder(Algorithm::Deflate).decode(&wire).is_err());
    }

    #[test]
    fn a_bomb_is_refused() {
        // Twice the largest inner frame, of zeros: a few kilobytes compressed.
        let zeros = vec![0u8; 2 * MAX_INFLATED];
        for algorithm in BOTH {
            let wire = wrap(&raw_stream(algorithm, &zeros));
            assert!(wire.len() < 64 * 1024);
            let mut dec = decoder(algorithm);
            assert_eq!(dec.decode(&wire).unwrap_err(), BOMB, "{algorithm:?}");
            // Poisoned.
            assert!(dec.decode(&message("x")).is_err());
        }
    }

    #[test]
    fn the_built_in_dictionary_is_intact_and_pays_off_on_a_fresh_connection() {
        assert!(d1().is_some(), "magic, id and size of protocol/zstd/d1.dict");
        let hello = message(r#"{"id":1,"result":{"build":"0.1.0+test","clientId":"c_9f2","hubId":"hub_7a1","targets":[{"id":"tbe40bad239a82426984bbbd8","name":"local","state":{"status":"connected"}}]}}"#);
        let size = |algorithm| {
            let mut wire = Vec::new();
            Encoder::new(algorithm, HUB_TO_CLIENT).encode(&hello, &mut wire).unwrap();
            assert_eq!(decoder(algorithm).decode(&wire).unwrap().len(), 1);
            wire.len()
        };
        let (with, without) = (size(Algorithm::ZstdD1), size(Algorithm::Zstd));
        assert!(with < without, "{with} with the dictionary, {without} without");
        // A decoder without the dictionary cannot read it (the frame names the dictionary).
        let mut wire = Vec::new();
        Encoder::new(Algorithm::ZstdD1, HUB_TO_CLIENT).encode(&message(&event(1)), &mut wire).unwrap();
        assert!(decoder(Algorithm::Zstd).decode(&wire).is_err());
    }

    #[test]
    fn a_hub_refuses_windows_above_its_limit() {
        for (tuning, accepted) in [(DAEMON_TO_HUB, true), (CLIENT_TO_HUB, true), (Tuning { window_log: 18, ..DAEMON_TO_HUB }, false)] {
            let mut wire = Vec::new();
            Encoder::new(Algorithm::ZstdD1, tuning).encode(&message(&event(1)), &mut wire).unwrap();
            let mut hub = decoder(Algorithm::ZstdD1);
            hub.limit_window(HUB_WINDOW_LOG_MAX);
            assert_eq!(hub.decode(&wire).is_ok(), accepted, "{tuning:?}");
        }
    }

    #[test]
    fn a_zstd_window_above_the_limit_is_refused() {
        let mut zstd = zstd::stream::raw::Encoder::new(1).unwrap();
        zstd.set_parameter(CParameter::WindowLog(ZSTD_WINDOW_LOG_MAX + 2)).unwrap();
        let mut out = Vec::with_capacity(4096);
        zstd_into(&mut zstd, &message("hi"), &mut out).unwrap();
        assert_eq!(decoder(Algorithm::Zstd).decode(&wrap(&out)).unwrap_err(), CORRUPT);
    }

    #[test]
    fn a_frame_cut_inside_an_inner_frame_is_fatal() {
        let raw = message("a whole message");
        for algorithm in BOTH {
            let wire = wrap(&raw_stream(algorithm, &raw[..raw.len() - 3]));
            assert!(matches!(decoder(algorithm).decode(&wire).unwrap_err(), FrameError::InvalidCompressed(_)));
        }
    }

    #[test]
    fn a_truncated_stream_yields_nothing_partial_and_a_reconnect_starts_fresh() {
        for algorithm in BOTH {
            let mut enc = Encoder::new(algorithm, HUB_TO_CLIENT);
            let mut wire = Vec::new();
            enc.encode(&message(&event(1)), &mut wire).unwrap();
            enc.encode(&message(&event(2)), &mut wire).unwrap();
            // The connection drops in the middle of the second 0x03 frame.
            let cut = wire.len() - 3;
            let mut dec = decoder(algorithm);
            assert_eq!(dec.decode(&wire[..cut]).unwrap(), vec![Frame::Message(event(1).into_bytes())]);
            assert!(dec.buffered() > 0);
            // A fresh connection starts a fresh stream: the old context is not needed.
            let mut wire = Vec::new();
            Encoder::new(algorithm, HUB_TO_CLIENT).encode(&message(&event(2)), &mut wire).unwrap();
            assert_eq!(decoder(algorithm).decode(&wire).unwrap(), vec![Frame::Message(event(2).into_bytes())]);
        }
    }

    #[test]
    fn corrupt_and_empty_payloads_are_fatal() {
        for algorithm in BOTH {
            let mut wire = Vec::new();
            Encoder::new(algorithm, HUB_TO_CLIENT).encode(&message(&event(1)), &mut wire).unwrap();
            let mut corrupt = wire.clone();
            for b in &mut corrupt[LENGTH_PREFIX + 1..] {
                *b ^= 0xa5;
            }
            let result = decoder(algorithm).decode(&corrupt);
            assert!(result.is_err() || result.unwrap() != vec![Frame::Message(event(1).into_bytes())]);
            let empty = [1, 0, 0, 0, KIND_COMPRESSED];
            assert!(matches!(decoder(algorithm).decode(&empty).unwrap_err(), FrameError::InvalidCompressed(_)));
        }
    }

    #[test]
    fn an_ended_stream_is_fatal() {
        let mut zstd = zstd::stream::raw::Encoder::new(1).unwrap();
        let mut out = Vec::with_capacity(4096);
        let raw = message("x");
        {
            let mut input = InBuffer::around(&raw[..]);
            let mut output = OutBuffer::around(&mut out);
            zstd.run(&mut input, &mut output).unwrap();
            while zstd.finish(&mut output, true).unwrap() != 0 {}
        }
        assert!(matches!(decoder(Algorithm::Zstd).decode(&wrap(&out)).unwrap_err(), FrameError::InvalidCompressed(_)));
    }

    #[test]
    fn a_compressed_frame_cannot_nest() {
        for algorithm in BOTH {
            let mut inner = Vec::new();
            Encoder::new(algorithm, HUB_TO_CLIENT).encode(&message("x"), &mut inner).unwrap();
            let wire = wrap(&raw_stream(algorithm, &inner));
            assert_eq!(decoder(algorithm).decode(&wire).unwrap_err(), FrameError::UnknownKind(KIND_COMPRESSED));
        }
    }
}
