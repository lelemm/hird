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
//! - **zstd**: one zstd frame per direction ([`ZSTD_LEVEL`], window `2^`[`ZSTD_WINDOW_LOG`]);
//!   each payload ends with `ZSTD_e_flush`. The decoder refuses windows above
//!   `2^`[`ZSTD_WINDOW_LOG_MAX`].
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

use crate::frame::{Frame, FrameDecoder, FrameError, KIND_COMPRESSED, KIND_MESSAGE, LENGTH_PREFIX, MAX_FRAME_LEN, Outer};

/// A compression algorithm this build speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Algorithm {
    /// Zstandard, preferred.
    Zstd,
    /// Raw DEFLATE, the fallback (every Node has it).
    Deflate,
}

impl Algorithm {
    /// Its name in the handshake.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Zstd => "zstd",
            Self::Deflate => "deflate",
        }
    }

    /// The algorithm a handshake name stands for, if this build speaks it.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "zstd" => Some(Self::Zstd),
            "deflate" => Some(Self::Deflate),
            _ => None,
        }
    }
}

/// What this build offers, most preferred first.
pub const OFFER: [Algorithm; 2] = [Algorithm::Zstd, Algorithm::Deflate];

/// The offer as handshake names.
pub fn offer() -> Vec<String> {
    OFFER.iter().map(|a| a.name().to_owned()).collect()
}

/// The server's choice: the first offered name this build speaks.
pub fn choose<S: AsRef<str>>(offered: &[S]) -> Option<Algorithm> {
    offered.iter().find_map(|name| Algorithm::parse(name.as_ref()))
}

/// The zstd level: fast enough for a phone, much better than deflate on JSON.
pub const ZSTD_LEVEL: i32 = 3;
/// The zstd window a sender uses (`2^19` = 512 KiB per direction). On 67.5 MB of real journal
/// events it compressed to 15.5 %, against 16.5 % at 256 KiB and 14.9 % at 1 MiB.
pub const ZSTD_WINDOW_LOG: u32 = 19;
/// The zstd match tables (`2^16` hash and `2^15` chain entries): on the same data they cost
/// 0.1 % of ratio against level 3's defaults and save about 384 KiB per compressor.
pub const ZSTD_HASH_LOG: u32 = 16;
/// See [`ZSTD_HASH_LOG`].
pub const ZSTD_CHAIN_LOG: u32 = 15;
/// The largest zstd window a receiver accepts (1 MiB): bounds the decoder's memory.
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
pub const SECRET_METHODS: [&str; 3] = ["\"request/respond\"", "\"inbox/respond\"", "\"hub/ssh/signIn\""];

/// Whether an encoded frame must travel plain: a JSON message that names a
/// [`SECRET_METHODS`] method anywhere (a routed `hub/request` names it in its params). A false
/// positive only costs compression.
pub fn stays_plain(frame: &[u8]) -> bool {
    if frame.get(LENGTH_PREFIX) != Some(&KIND_MESSAGE) {
        return false;
    }
    let payload = &frame[LENGTH_PREFIX + 1..];
    match std::str::from_utf8(payload) {
        Ok(text) => SECRET_METHODS.iter().any(|m| text.contains(m)),
        // Not text: cannot tell, so keep it out of the context.
        Err(_) => true,
    }
}

enum Deflater {
    Zstd(Box<zstd::stream::raw::Encoder<'static>>),
    Deflate(Box<Compress>),
}

/// Wraps complete encoded frames in `0x03` frames. One per connection and direction; the
/// compressor's state is created on first use.
pub struct Encoder {
    algorithm: Algorithm,
    engine: Option<Deflater>,
}

impl std::fmt::Debug for Encoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Encoder").field("algorithm", &self.algorithm).field("started", &self.engine.is_some()).finish()
    }
}

impl Encoder {
    /// A fresh stream.
    pub fn new(algorithm: Algorithm) -> Self {
        Self { algorithm, engine: None }
    }

    /// The negotiated algorithm.
    pub fn algorithm(&self) -> Algorithm {
        self.algorithm
    }

    /// Appends the wire form of `frames` — a sequence of complete encoded `0x01` / `0x02`
    /// frames, in the order they must arrive — to `out`. Consecutive frames share a `0x03`
    /// frame up to [`GROUP_LIMIT`] raw bytes; a frame above [`MAX_COMPRESS_INPUT`], or one that
    /// [`stays_plain`], is copied plain in its place. Fails only when `frames` is not whole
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
            if size > MAX_COMPRESS_INPUT || stays_plain(&frames[at..end]) {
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
            None => self.engine.insert(Self::start(self.algorithm)?),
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

    fn start(algorithm: Algorithm) -> Result<Deflater, FrameError> {
        Ok(match algorithm {
            Algorithm::Deflate => Deflater::Deflate(Box::new(Compress::new(Compression::fast(), false))),
            Algorithm::Zstd => {
                let failed = |_| FrameError::InvalidCompressed("zstd could not start");
                let mut zstd = zstd::stream::raw::Encoder::new(ZSTD_LEVEL).map_err(failed)?;
                zstd.set_parameter(CParameter::WindowLog(ZSTD_WINDOW_LOG)).map_err(failed)?;
                zstd.set_parameter(CParameter::HashLog(ZSTD_HASH_LOG)).map_err(failed)?;
                zstd.set_parameter(CParameter::ChainLog(ZSTD_CHAIN_LOG)).map_err(failed)?;
                zstd.set_parameter(CParameter::ChecksumFlag(false)).map_err(failed)?;
                zstd.set_parameter(CParameter::ContentSizeFlag(false)).map_err(failed)?;
                Deflater::Zstd(Box::new(zstd))
            }
        })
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
        Self { outer: FrameDecoder::new(), inner: FrameDecoder::new(), algorithm: None, inflate: None, error: None }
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
                        None => self.inflate.insert(Inflate::start(self.algorithm.unwrap_or(Algorithm::Deflate))?),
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
    fn start(algorithm: Algorithm) -> Result<Self, FrameError> {
        let engine = match algorithm {
            Algorithm::Deflate => Inflater::Deflate(Box::new(Decompress::new(false))),
            Algorithm::Zstd => {
                let failed = |_| FrameError::InvalidCompressed("zstd could not start");
                let mut zstd = zstd::stream::raw::Decoder::new().map_err(failed)?;
                zstd.set_parameter(DParameter::WindowLogMax(ZSTD_WINDOW_LOG_MAX)).map_err(failed)?;
                Inflater::Zstd(Box::new(zstd))
            }
        };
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

    const BOTH: [Algorithm; 2] = OFFER;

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
        match Encoder::start(algorithm).unwrap() {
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
        assert_eq!(offer(), ["zstd", "deflate"]);
        assert_eq!(choose(&["brotli", "deflate", "zstd"]), Some(Algorithm::Deflate));
        assert_eq!(choose(&["zstd", "deflate"]), Some(Algorithm::Zstd));
        assert_eq!(choose::<&str>(&[]), None);
        assert_eq!(choose(&["lz4"]), None);
    }

    #[test]
    fn round_trip() {
        for algorithm in BOTH {
            let mut enc = Encoder::new(algorithm);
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
        Encoder::new(Algorithm::Deflate).encode(&message(&event(1)), &mut wire).unwrap();
        assert!(!wire.ends_with(&SYNC_TAIL));
    }

    #[test]
    fn many_messages_share_the_window() {
        for algorithm in BOTH {
            let mut enc = Encoder::new(algorithm);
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
            let mut enc = Encoder::new(algorithm);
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
    fn secrets_stay_out_of_the_shared_context() {
        let secret = message(r#"{"id":4,"method":"request/respond","params":{"answer":{"text":"hunter2"}}}"#);
        let routed = message(r#"{"id":5,"method":"hub/request","params":{"method":"inbox/respond","params":{}}}"#);
        let password = message(r#"{"id":6,"method":"hub/ssh/signIn","params":{"password":"pw"}}"#);
        assert!(stays_plain(&secret) && stays_plain(&routed) && stays_plain(&password));
        assert!(!stays_plain(&message(&event(1))));
        for algorithm in BOTH {
            let mut wire = Vec::new();
            let raw = [message(&event(1)), secret.clone(), message(&event(2)), routed.clone(), password.clone()].concat();
            Encoder::new(algorithm).encode(&raw, &mut wire).unwrap();
            // The secrets are plain, in place.
            assert!(wire.windows(7).any(|w| w == b"hunter2"));
            assert!(wire.windows(secret.len()).any(|w| w == secret));
            assert_eq!(compressed_frames(&wire), 2);
            let got = decoder(algorithm).decode(&wire).unwrap();
            assert_eq!(got.len(), 5);
            assert_eq!(got[1], Frame::Message(secret[5..].to_vec()));
        }
    }

    #[test]
    fn groups_stay_small_and_large_frames_go_plain() {
        for algorithm in BOTH {
            let mut enc = Encoder::new(algorithm);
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

    #[test]
    fn incompressible_frames_still_fit() {
        let mut x: u32 = 1;
        let noise: Vec<u8> = (0..MAX_COMPRESS_INPUT - 9)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        let mut raw = Vec::new();
        encode_data_frame(StreamId(3), &noise, &mut raw).unwrap();
        assert_eq!(raw.len(), MAX_COMPRESS_INPUT);
        for algorithm in BOTH {
            let mut wire = Vec::new();
            Encoder::new(algorithm).encode(&raw, &mut wire).unwrap();
            assert_eq!(compressed_frames(&wire), 1);
            assert_eq!(decoder(algorithm).decode(&wire).unwrap(), vec![Frame::Data { stream: StreamId(3), bytes: noise.clone() }]);
        }
    }

    #[test]
    fn a_compressed_frame_is_refused_unless_agreed() {
        let mut wire = Vec::new();
        Encoder::new(Algorithm::Zstd).encode(&message("hi"), &mut wire).unwrap();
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
            let mut enc = Encoder::new(algorithm);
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
            Encoder::new(algorithm).encode(&message(&event(2)), &mut wire).unwrap();
            assert_eq!(decoder(algorithm).decode(&wire).unwrap(), vec![Frame::Message(event(2).into_bytes())]);
        }
    }

    #[test]
    fn corrupt_and_empty_payloads_are_fatal() {
        for algorithm in BOTH {
            let mut wire = Vec::new();
            Encoder::new(algorithm).encode(&message(&event(1)), &mut wire).unwrap();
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
            Encoder::new(algorithm).encode(&message("x"), &mut inner).unwrap();
            let wire = wrap(&raw_stream(algorithm, &inner));
            assert_eq!(decoder(algorithm).decode(&wire).unwrap_err(), FrameError::UnknownKind(KIND_COMPRESSED));
        }
    }
}
