//! Voice input state (docs/plan/voice.md), without UI: one dictation at a time per window,
//! its audio held back until the target grants credit, and the words so far. The words go
//! only to the composer, and only when the UI takes them ([`Dictation::text`] while it runs,
//! [`DictationOutcome`] once it is over); nothing here sends a message or touches the journal.
//! Audio lives in memory only while it waits for credit.
//!
//! Dictation is not bound to the composer's thread (P392): any instance that transcribes, on
//! any connected target, serves any composer — a thread's or a new-thread draft's. The hub
//! chooses; [`transcriber`] makes the same choice beforehand, so the microphone shows (or says
//! why not) and names who will transcribe.

use std::collections::VecDeque;

use hird_protocol::transcription::{self, Candidate, Choice, Context};
use hird_protocol::{InstanceId, StreamId, TargetId, VoiceFormat};

use crate::attachments::DraftRef;
use crate::state::AppState;

/// Audio waiting for the stream or for credit, at most. Past it new audio is dropped (and
/// counted): the target is not keeping up, and the user sees it end with an error.
pub const MAX_QUEUED_AUDIO: usize = 2 * 1024 * 1024;

/// The whole recording is kept, in memory only, so that a dictation survives a lost
/// connection to the hub (P618): after the window attaches again it is sent once more, from
/// the start, to a new dictation. Up to the transcriber's `maxSeconds`, else two minutes; a
/// longer recording ends with the connection as before.
const KEPT_SECONDS_DEFAULT: u64 = 120;
/// Whatever the format says, at most this much is kept.
const MAX_KEPT_AUDIO: usize = 16 * 1024 * 1024;

fn kept_limit(format: &VoiceFormat) -> usize {
    let seconds = format.max_seconds.map_or(KEPT_SECONDS_DEFAULT, u64::from);
    let per_second = u64::from(format.sample_rate) * u64::from(format.channels.max(1)) * 2;
    usize::try_from(seconds.saturating_mul(per_second)).unwrap_or(usize::MAX).min(MAX_KEPT_AUDIO)
}

/// The composer's own target and instance: a thread's, or what a draft has chosen so far.
pub fn context_of(state: &AppState, draft: &DraftRef) -> (Option<TargetId>, Option<InstanceId>) {
    match draft {
        DraftRef::Thread(key) => (Some(key.target.clone()), state.summary(key).map(|s| s.instance.clone())),
        DraftRef::New(id) => state.new_threads.iter().find(|d| d.id == *id).map_or((None, None), |d| (d.target.clone(), d.instance.clone())),
    }
}

/// Who would transcribe for `draft` now, or why nobody can: the same choice the hub makes
/// ([`hird_protocol::transcription::choose`]) over the targets this window knows. The only test
/// the UI makes before offering the microphone (invariant 4: never the provider kind).
pub fn transcriber(state: &AppState, draft: &DraftRef) -> Choice {
    let (target, instance) = context_of(state, draft);
    let candidates: Vec<Candidate<'_>> = state
        .targets
        .iter()
        .map(|t| Candidate { target: &t.entry.id, name: t.entry.name.as_str(), connected: t.connected(), providers: &t.providers })
        .collect();
    transcription::choose(Context { target: target.as_ref(), instance: instance.as_ref() }, &candidates)
}

/// Where a dictation is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DictationPhase {
    /// `hub/voice/start` sent, no answer yet; audio is queued.
    Starting,
    /// Recording: audio flows as credit allows.
    Recording,
    /// The user stopped; `hub/voice/stop` is sent (or will be, once the start is answered) and
    /// the final words are awaited.
    Stopping,
}

/// The running dictation.
#[derive(Clone, Debug)]
pub struct Dictation {
    /// The composer that gets the words.
    pub key: DraftRef,
    /// The transcriber's target: the hub's answer once started, the window's own choice before.
    pub target: TargetId,
    /// "Claude on wsl: Ubuntu": who transcribes.
    pub label: String,
    pub phase: DictationPhase,
    /// The hub-local stream, once started.
    pub stream: Option<StreamId>,
    /// What to record: the chosen transcriber's, confirmed by the hub's answer.
    pub format: Option<VoiceFormat>,
    /// The words so far: replaced by each transcript, never appended to.
    pub text: String,
    /// The target said `text` will not change again.
    pub is_final: bool,
    /// Audio bytes dropped because too much was waiting.
    pub dropped: u64,
    pub(crate) credit: u64,
    pub(crate) queued: VecDeque<u8>,
    /// Bytes handed to the link so far.
    pub(crate) sent: u64,
    /// `hub/voice/stop` has gone out.
    pub(crate) stop_sent: bool,
    /// Cancelled while starting: cancel as soon as the stream is known.
    pub(crate) cancel_on_start: bool,
    /// Every byte recorded so far, for a resume after a lost connection (P618); `None` once
    /// the recording outgrew [`kept_limit`].
    pub(crate) recorded: Option<Vec<u8>>,
    /// The connection to the hub was lost: the dictation waits for the next attach, still
    /// recording, and then starts again with the whole recording.
    pub suspended: bool,
    /// The spoken language asked for, sent again with a resumed start.
    pub(crate) language: Option<String>,
    /// The hub decodes IMA ADPCM from this window (P618): audio is encoded as it is sent, and
    /// credit and the stop's byte count are in encoded bytes.
    pub(crate) encoder: Option<Codec>,
}

impl Dictation {
    pub(crate) fn new(key: DraftRef, target: TargetId, label: String, format: VoiceFormat) -> Self {
        Self {
            key,
            target,
            label,
            phase: DictationPhase::Starting,
            stream: None,
            format: Some(format),
            text: String::new(),
            is_final: false,
            dropped: 0,
            credit: 0,
            queued: VecDeque::new(),
            sent: 0,
            stop_sent: false,
            cancel_on_start: false,
            recorded: Some(Vec::new()),
            suspended: false,
            language: None,
            encoder: None,
        }
    }

    /// The connection to the hub is gone, and with it the stream. Whether the dictation can go
    /// on after the next attach: it can when its whole recording was kept.
    pub(crate) fn suspend(&mut self) -> bool {
        if self.recorded.is_none() || self.cancel_on_start {
            return false;
        }
        self.suspended = true;
        self.stream = None;
        self.credit = 0;
        true
    }

    /// Attached again: everything recorded is queued once more for a new stream, whose
    /// transcript replaces the words shown so far.
    pub(crate) fn resume(&mut self) {
        self.suspended = false;
        self.queued = self.recorded.clone().unwrap_or_default().into();
        self.sent = 0;
        self.stop_sent = false;
        self.is_final = false;
        self.encoder = None;
        if self.phase == DictationPhase::Recording {
            self.phase = DictationPhase::Starting;
        }
    }

    /// Queue recorded audio (in `format`). Never blocks; drops past [`MAX_QUEUED_AUDIO`].
    pub(crate) fn push_audio(&mut self, pcm: &[u8]) {
        if self.phase == DictationPhase::Stopping {
            return;
        }
        let limit = self.format.as_ref().map_or(0, kept_limit).max(MAX_QUEUED_AUDIO);
        let room = limit.saturating_sub(self.queued.len());
        let take = room.min(pcm.len());
        self.queued.extend(&pcm[..take]);
        self.dropped += (pcm.len() - take) as u64;
        let keep = self.format.as_ref().map_or(0, kept_limit);
        if let Some(all) = &mut self.recorded {
            if all.len() + take <= keep && take == pcm.len() {
                all.extend_from_slice(pcm);
            } else {
                self.recorded = None;
            }
        }
    }

    /// The next chunk the credit allows, if any.
    pub(crate) fn next_chunk(&mut self) -> Option<(StreamId, Vec<u8>)> {
        let stream = self.stream?;
        let credit = usize::try_from(self.credit).unwrap_or(usize::MAX).min(hird_protocol::frame::MAX_DATA_PAYLOAD);
        if credit == 0 {
            return None;
        }
        let stopping = self.phase == DictationPhase::Stopping;
        // The bytes for the link, and the credit they cost.
        let (bytes, cost): (Vec<u8>, usize) = match &mut self.encoder {
            None => {
                let n = credit.min(self.queued.len());
                let bytes: Vec<u8> = self.queued.drain(..n).collect();
                (bytes, n)
            }
            Some(Codec::Adpcm(encoder)) => {
                // Whole samples whose encoded bytes fit the credit.
                let room = (credit * 2).saturating_sub(usize::from(encoder.has_pending()));
                let samples = (self.queued.len() / 2).min(room);
                let mut out = Vec::new();
                if samples > 0 {
                    let pcm: Vec<u8> = self.queued.drain(..samples * 2).collect();
                    encoder.encode(&pcm, &mut out);
                }
                if stopping && self.queued.len() < 2 && out.len() < credit {
                    // The end: the last half byte goes, and an odd stray byte never will.
                    self.queued.clear();
                    out.extend(encoder.finish());
                }
                let n = out.len();
                (out, n)
            }
            Some(Codec::Opus(encoder)) => {
                // Whole 20 ms frames, each costing the PCM bytes it decodes to; the last
                // partial frame is padded once the user stopped.
                let frame = encoder.frame_bytes();
                let mut out = Vec::new();
                let mut cost = 0;
                while credit - cost >= frame && (self.queued.len() >= frame || (stopping && !self.queued.is_empty())) {
                    let take = frame.min(self.queued.len());
                    let pcm: Vec<u8> = self.queued.drain(..take).collect();
                    if encoder.encode_frame(&pcm, &mut out).is_err() {
                        self.dropped += take as u64;
                        continue;
                    }
                    cost += frame;
                }
                (out, cost)
            }
        };
        if bytes.is_empty() {
            return None;
        }
        self.credit -= cost as u64;
        self.sent += cost as u64;
        Some((stream, bytes))
    }

    /// Every byte the hub will have received once the queue drains: `voice/stop`'s `bytes`
    /// (for Opus, the PCM bytes the packets decode to).
    pub(crate) fn total_bytes(&self) -> u64 {
        match &self.encoder {
            None => self.sent + self.queued.len() as u64,
            Some(Codec::Adpcm(encoder)) => self.sent + encoder.bytes_for(self.queued.len() as u64 / 2),
            Some(Codec::Opus(encoder)) => {
                let frame = encoder.frame_bytes() as u64;
                self.sent + (self.queued.len() as u64).div_ceil(frame) * frame
            }
        }
    }
}

/// How this window's audio travels to the hub, when the hub decodes it (P618).
#[derive(Clone, Debug)]
pub(crate) enum Codec {
    Adpcm(hird_protocol::adpcm::Encoder),
    Opus(Box<hird_protocol::opus_stream::Encoder>),
}

impl Codec {
    /// The codec the hub agreed to in its start answer, for `format`; none for plain PCM.
    pub(crate) fn agreed(encoding: Option<&hird_protocol::AudioEncoding>, format: &VoiceFormat) -> Option<Self> {
        match encoding? {
            hird_protocol::AudioEncoding::ImaAdpcm => Some(Self::Adpcm(hird_protocol::adpcm::Encoder::new())),
            hird_protocol::AudioEncoding::Opus => hird_protocol::opus_stream::Encoder::new(format.sample_rate).ok().map(|e| Self::Opus(Box::new(e))),
            _ => None,
        }
    }
}

/// A dictation that is over, for the UI to take once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DictationOutcome {
    /// The composer that gets the words.
    pub key: DraftRef,
    /// The words to insert at the caret (empty after a cancel or when nothing was heard).
    pub text: String,
    /// Why it ended early, in words for the user.
    pub error: Option<String>,
}
