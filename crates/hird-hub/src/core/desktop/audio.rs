//! One bounded playback worker per local session. The RDP callback never
//! waits for a listener, a codec, a picture acknowledgment or the hub core.
use super::{ClientKey, Core, DesktopRef, ErrorCode, ErrorObject, HashMap, Value, err};
use crate::attach_writer::{RealtimeSender, Sender};
use hird_protocol::{
    StreamId,
    attach::DesktopAudioParams,
    desktop_audio::{Codec, Encoder, Packet, stream_id},
};
use hird_rdp::{Playback, Wave, WaveData};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_AGE: Duration = Duration::from_millis(100);
const CAPACITY: usize = 5;

#[derive(Default)]
pub(super) struct Audience {
    listening: AtomicBool,
    // Only these handles keep queued attach packets valid. Never clone them.
    listeners: Mutex<HashMap<StreamId, (Instant, RealtimeSender)>>,
}

pub(super) enum Route {
    Disabled,
    Remote,
    Local(Arc<Audience>),
}

impl Drop for Route {
    fn drop(&mut self) {
        if let Self::Local(a) = self {
            a.listening.store(false, Ordering::Release);
            a.listeners.lock().unwrap().clear();
        }
    }
}

impl Route {
    pub(super) fn start(enabled: bool, remote: bool, slow: bool) -> (Self, Playback) {
        if remote {
            return (Self::Remote, Playback::Remote);
        }
        if !enabled {
            return (Self::Disabled, Playback::Disabled);
        }
        let audience = Arc::new(Audience::default());
        let worker = audience.clone();
        let (tx, rx) = mpsc::sync_channel(CAPACITY);
        if std::thread::Builder::new()
            .name("desktop-playback".into())
            .spawn(move || {
                let mut encoder = Worker::default();
                for (index, wave) in rx {
                    encoder.process(&worker, index, wave);
                }
            })
            .is_err()
        {
            return (Self::Disabled, Playback::Disabled);
        }
        let callback = audience.clone();
        let mut index = 0u32;
        let deliver = Box::new(move |wave| {
            index = index.wrapping_add(1);
            if callback.listening.load(Ordering::Acquire) {
                let _ = tx.try_send((index, wave));
            }
        });
        let playback = if slow {
            Playback::LocalSlow(deliver)
        } else {
            Playback::Local(deliver)
        };
        (Self::Local(audience), playback)
    }

    pub(super) fn listen(&self, stream: StreamId, tx: Option<&Sender>) {
        let Self::Local(a) = self else { return };
        let mut listeners = a.listeners.lock().unwrap();
        if let Some(tx) = tx {
            listeners.entry(stream).or_insert_with(|| {
                (
                    Instant::now(),
                    tx.realtime(stream_id(stream), CAPACITY, Some(MAX_AGE)),
                )
            });
        } else {
            listeners.remove(&stream);
        }
        a.listening.store(!listeners.is_empty(), Ordering::Release);
    }
}

impl Core {
    // The server chooses one format at connect. Use the lowest budget of
    // the audio viewers present at that point, including a muted phone.
    pub(super) fn desktop_playback(&self, desktop: &DesktopRef, remote: bool) -> (Route, Playback) {
        let mut viewers = self
            .desktops
            .viewers
            .values()
            .filter(|v| &v.desktop == desktop && v.audio_muted.is_some())
            .filter_map(|v| self.clients.get(&v.client))
            .peekable();
        let enabled = viewers.peek().is_some();
        let slow = viewers.any(|c| {
            c.link.constrained(c.remote) || c.tx.load.longest_write_ms.load(Ordering::Relaxed) > 0
        });
        Route::start(enabled, remote, slow)
    }

    pub(super) fn desktop_listen(&self, stream: StreamId) {
        let Some(viewer) = self.desktops.viewers.get(&stream) else {
            return;
        };
        let Some(live) = self
            .desktops
            .desks
            .get(&viewer.desktop)
            .and_then(|d| d.live.as_ref())
        else {
            return;
        };
        let ready = viewer.pacing.as_ref().is_some_and(|p| p.ready());
        let tx = if ready && viewer.audio_muted == Some(false) {
            self.clients.get(&viewer.client).map(|c| &c.tx)
        } else {
            None
        };
        live.audio.listen(stream, tx);
    }

    pub(super) fn desktop_listen_all(&self, desktop: &DesktopRef) {
        for (&stream, v) in &self.desktops.viewers {
            if &v.desktop == desktop {
                self.desktop_listen(stream);
            }
        }
    }

    pub(super) fn desktop_audio(
        &mut self,
        client: ClientKey,
        p: &DesktopAudioParams,
    ) -> Result<Value, ErrorObject> {
        let Some(v) = self
            .desktops
            .viewers
            .get_mut(&p.stream)
            .filter(|v| v.client == client && v.audio_muted.is_some())
        else {
            return Err(err(
                ErrorCode::InvalidParams,
                "unknown desktop audio stream",
            ));
        };
        let desktop = v.desktop.clone();
        if p.muted.is_some() {
            v.audio_muted = p.muted;
            self.desktop_listen(p.stream);
        }
        if let Some(remote) = p.remote
            && let Some(d) = self.desktops.desks.get_mut(&desktop)
            && d.remembered.audio_remote != remote
        {
            d.remembered.audio_remote = remote;
            self.desktops.save();
            self.desktop_changed(&desktop);
        }
        Ok(Value::Object(serde_json::Map::new()))
    }
}

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

fn now_us() -> u64 {
    micros(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default(),
    )
}

#[derive(Default)]
struct Worker {
    next_wave: Option<u32>,
    sequence: u32,
    pcm: Option<Pcm>,
}

impl Worker {
    fn process(&mut self, audience: &Audience, index: u32, wave: Wave) {
        if !audience.listening.load(Ordering::Acquire) || wave.received.elapsed() > MAX_AGE {
            self.pcm = None;
            return;
        }
        if self.next_wave.is_some_and(|next| next != index) {
            self.pcm = None;
            self.sequence = self.sequence.wrapping_add(1);
        }
        self.next_wave = Some(index.wrapping_add(1));
        let sequence = &mut self.sequence;
        let mut send = |codec, received: Instant, timestamp, payload: &[u8]| {
            let number = *sequence;
            *sequence = sequence.wrapping_add(1);
            let encoded = Instant::now();
            let age = encoded.saturating_duration_since(received);
            if age > MAX_AGE {
                return;
            }
            let encoded_us = now_us();
            let listeners = audience.listeners.lock().unwrap();
            let packet = Packet {
                codec,
                sequence: number,
                timestamp,
                received_us: encoded_us.saturating_sub(micros(age)),
                dispatched_us: encoded_us
                    .saturating_sub(micros(encoded.saturating_duration_since(wave.dispatched))),
                encoded_us,
                sent_us: now_us(),
                payload,
            };
            let Some(bytes) = packet.encode() else { return };
            for (since, sender) in listeners.values() {
                // Never deliver samples received before join or unmute.
                if *since <= received {
                    let _ = sender.send(bytes.clone());
                }
            }
        };
        match wave.data {
            WaveData::Pcm {
                samples,
                rate,
                channels,
            } => {
                if !(8000..=48000).contains(&rate)
                    || !(1..=2).contains(&channels)
                    || samples.len() > 32767
                    || !samples.len().is_multiple_of(usize::from(channels))
                {
                    self.pcm = None;
                    return;
                }
                if self.pcm.as_ref().is_none_or(|p| {
                    p.rate != rate
                        || p.channels != channels
                        || wave.received.saturating_duration_since(p.received) > MAX_AGE
                }) {
                    self.pcm = Pcm::new(rate, channels, wave.received);
                }
                if let Some(pcm) = &mut self.pcm {
                    pcm.push(&samples, wave.received, wave.timestamp, send);
                }
            }
            WaveData::Aac(bytes) => {
                self.pcm = None;
                send(Codec::Aac, wave.received, wave.timestamp, &bytes);
            }
            WaveData::Opus(bytes) => {
                self.pcm = None;
                send(Codec::Opus, wave.received, wave.timestamp, &bytes);
            }
        }
    }
}

// Streaming linear interpolation, retaining fractional phase across waves.
// At most one partial interleaved frame remains in memory between calls.
struct Pcm {
    rate: u32,
    channels: u16,
    encoder: Encoder,
    phase: u32,
    previous: Option<[i16; 2]>,
    samples: Vec<i16>,
    received: Instant,
    timestamp: u32,
}

impl Pcm {
    fn new(rate: u32, channels: u16, received: Instant) -> Option<Self> {
        Some(Self {
            rate,
            channels,
            encoder: Encoder::new()?,
            phase: 0,
            previous: None,
            samples: Vec::with_capacity(1920),
            received,
            timestamp: 0,
        })
    }

    fn push(
        &mut self,
        data: &[i16],
        received: Instant,
        timestamp: u32,
        mut send: impl FnMut(Codec, Instant, u32, &[u8]),
    ) {
        let target = Codec::Opus.sample_rate();
        for (i, input) in data.chunks_exact(usize::from(self.channels)).enumerate() {
            let pair = [input[0], input[input.len() - 1]];
            let prev = self.previous.replace(pair).unwrap_or(pair);
            self.phase += target;
            while self.phase >= self.rate {
                self.phase -= self.rate;
                if self.samples.is_empty() {
                    self.received = received;
                    self.timestamp = timestamp
                        .wrapping_add(u32::try_from(i).unwrap_or_default() * 1000 / self.rate);
                }
                for (a, b) in prev.into_iter().zip(pair) {
                    let weight = i64::from(self.phase);
                    let scale = i64::from(target);
                    let sample = (i64::from(a) * weight + i64::from(b) * (scale - weight)) / scale;
                    self.samples.push(i16::try_from(sample).unwrap_or_default());
                }
                if self.samples.len() == 1920 {
                    if received.elapsed() > MAX_AGE {
                        self.samples.clear();
                        return;
                    }
                    if let Some(bytes) = self.encoder.encode(&self.samples) {
                        send(Codec::Opus, self.received, self.timestamp, bytes);
                    }
                    self.samples.clear();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attach_writer;

    fn wave() -> Wave {
        Wave {
            received: Instant::now(),
            dispatched: Instant::now(),
            timestamp: 350,
            data: WaveData::Aac(vec![21; 12]),
        }
    }

    #[test]
    fn a_slow_viewer_is_bounded_and_cannot_hold_back_another() {
        let audience = Arc::new(Audience::default());
        let route = Route::Local(audience.clone());
        let (tx, mut slow) = attach_writer::channel();
        let (other, mut fast) = attach_writer::channel();
        route.listen(StreamId(1), Some(&tx));
        route.listen(StreamId(2), Some(&other));
        let mut worker = Worker::default();
        for index in 0..10 {
            worker.process(&audience, index, wave());
            let Some(attach_writer::Packet::Realtime(id, bytes, _)) = fast.try_recv() else {
                panic!()
            };
            assert_eq!(id, stream_id(StreamId(2)));
            let p = Packet::decode(&bytes).unwrap();
            assert_eq!((p.codec, p.timestamp, p.sequence), (Codec::Aac, 350, index));
            assert!(p.payload == [21; 12]);
        }
        assert_eq!(tx.load.queue.pending(), CAPACITY);
        route.listen(StreamId(1), None);
        let mut frame = Vec::new();
        while let Some(packet) = slow.try_recv() {
            packet.encode(&mut frame).unwrap();
            assert!(frame.is_empty());
        }
        worker.process(&audience, 10, wave());
        assert!(slow.try_recv().is_none());
        drop(route);
        fast.try_recv().unwrap().encode(&mut frame).unwrap();
        assert!(frame.is_empty());
        assert!(!audience.listening.load(Ordering::Acquire));
    }

    #[test]
    fn stale_and_pre_join_waves_are_discarded() {
        let audience = Arc::new(Audience::default());
        let route = Route::Local(audience.clone());
        let (tx, mut rx) = attach_writer::channel();
        let mut worker = Worker::default();
        worker.process(&audience, 0, wave());
        assert_eq!(worker.sequence, 0);
        route.listen(StreamId(1), Some(&tx));
        worker.process(
            &audience,
            1,
            Wave {
                received: Instant::now() - Duration::from_secs(1),
                ..wave()
            },
        );
        assert_eq!(worker.sequence, 0);
        audience
            .listeners
            .lock()
            .unwrap()
            .get_mut(&StreamId(1))
            .unwrap()
            .0 = Instant::now() + Duration::from_secs(1);
        worker.process(&audience, 2, wave());
        assert!(rx.try_recv().is_none());
    }

    #[test]
    fn pcm_fallback_preserves_phase_across_short_waves() {
        let now = Instant::now() + Duration::from_secs(1);
        let mut pcm = Pcm::new(44100, 1, now).unwrap();
        let mut frames = Vec::new();
        for (offset, samples) in [(0, 317), (7, 565)] {
            pcm.push(
                &vec![13; samples],
                now,
                offset,
                |codec, _, timestamp, bytes| {
                    assert!(!bytes.is_empty());
                    frames.push((codec, timestamp));
                },
            );
        }
        assert_eq!(frames, [(Codec::Opus, 0)]);
        assert!(pcm.samples.is_empty());
        assert_eq!(pcm.phase, 0);
    }

    #[test]
    fn preference_round_trips_and_old_stores_default_to_local() {
        let mut value: super::super::Remembered = serde_json::from_str("{}").unwrap();
        assert!(!value.audio_remote);
        value.audio_remote = true;
        let wire = serde_json::to_value(&value).unwrap();
        assert_eq!(wire["audioRemote"], true);
        assert_eq!(
            serde_json::from_value::<super::super::Remembered>(wire).unwrap(),
            value
        );
    }
}
