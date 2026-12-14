//! Server-to-client audio over the existing RDP connection.

use std::borrow::Cow;
use std::fmt;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ironrdp_connector::{ClientConnector, encode_send_data_request};
use ironrdp_core::{WriteBuf, decode};
use ironrdp_dvc::DrdynvcClient;
use ironrdp_pdu::mcs::SendDataRequest;
use ironrdp_pdu::rdp::ClientInfoPdu;
use ironrdp_pdu::rdp::client_info::ClientInfoFlags;
use ironrdp_pdu::x224::X224;
use ironrdp_rdpdr::{NoopRdpdrBackend, Rdpdr};
use ironrdp_rdpsnd::client::{Rdpsnd, RdpsndClientHandler, RdpsndDvcState};
use ironrdp_rdpsnd::pdu::{AudioFormat, PitchPdu, QualityMode, VolumePdu, WaveFormat};

pub enum Playback {
    Disabled,
    /// Leave sound at the server's console.
    Remote,
    /// Runs on the RDP thread. The callback must enqueue without blocking or drop.
    Local(Box<dyn FnMut(Wave) + Send>),
    /// Same callback contract as Local, requesting 48 kbps AAC instead of 96.
    LocalSlow(Box<dyn FnMut(Wave) + Send>),
}

pub struct Wave {
    /// Latest tunnel chunk read by the session, before RDP processing.
    pub received: Instant,
    pub dispatched: Instant,
    /// Server milliseconds. Legacy WAVE timestamps wrap at 16 bits.
    pub timestamp: u32,
    pub data: WaveData,
}

pub enum WaveData {
    /// AAC_MS, 44.1 kHz stereo.
    Aac(Vec<u8>),
    /// Opus, 48 kHz stereo.
    Opus(Vec<u8>),
    Pcm {
        samples: Vec<i16>,
        rate: u32,
        channels: u16,
    },
}

impl fmt::Debug for Playback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Disabled => "Disabled",
            Self::Remote => "Remote",
            Self::Local(_) => "Local",
            Self::LocalSlow(_) => "LocalSlow",
        })
    }
}

impl fmt::Debug for WaveData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Aac(_) => "Aac",
            Self::Opus(_) => "Opus",
            Self::Pcm { .. } => "Pcm",
        })
    }
}

impl fmt::Debug for Wave {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Wave").field("data", &self.data).finish_non_exhaustive()
    }
}

impl Playback {
    pub(crate) fn configure(self, mut connector: ClientConnector, mut dynamic: DrdynvcClient) -> ClientConnector {
        let Some(sink) = self.sink() else {
            return connector.with_static_channel(dynamic);
        };
        connector.config.enable_audio_playback = true;
        // Windows requires rdpdr for redirected sound. No devices or drives.
        connector = connector
            .with_static_channel(Rdpdr::new(Box::new(NoopRdpdrBackend), "hird".into()))
            .with_static_channel(Rdpsnd::new(Box::new(sink.clone())).with_quality_mode(QualityMode::Dynamic));
        let playback = RdpsndDvcState::new(Box::new(sink)).with_quality_mode(QualityMode::Dynamic);
        dynamic = dynamic.with_dynamic_channel(playback.channel());
        connector.with_static_channel(dynamic)
    }

    fn sink(self) -> Option<Sink> {
        let (callback, aac_bytes_per_sec) = match self {
            Self::Local(callback) => (callback, 12_000),
            Self::LocalSlow(callback) => (callback, 6_000),
            Self::Remote | Self::Disabled => return None,
        };
        Some(Sink {
            callback: Arc::new(Mutex::new(callback)),
            aac_bytes_per_sec,
        })
    }
}

// The static and dynamic channels have separate negotiation state, but both
// run synchronously on the same session thread and share one callback.
type Callback = Box<dyn FnMut(Wave) + Send>;

#[derive(Clone)]
struct Sink {
    callback: Arc<Mutex<Callback>>,
    aac_bytes_per_sec: u32,
}

impl fmt::Debug for Sink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sink")
    }
}

fn preference(f: &AudioFormat, aac_bytes_per_sec: u32) -> Option<(u8, u32)> {
    // Bound the codec-specific data we echo in the formats response.
    if f.data.as_ref().is_some_and(|extra| extra.len() > 256) {
        return None;
    }
    match (f.format, f.n_samples_per_sec, f.n_channels) {
        (WaveFormat::OPUS, 48_000, 2) => Some((0, 0)),
        // A single AAC entry yields one short AAC access unit per Windows wave.
        (WaveFormat::AAC_MS, 44_100, 2) if f.n_avg_bytes_per_sec == aac_bytes_per_sec => Some((1, 0)),
        (WaveFormat::PCM, rate @ 8_000..=48_000, channels @ 1..=2)
            if f.bits_per_sample == 16 && f.n_block_align == channels * 2 =>
        {
            Some((if channels == 2 { 2 } else { 3 }, 48_000 - rate))
        }
        _ => None,
    }
}

impl RdpsndClientHandler for Sink {
    fn get_formats(&self) -> &[AudioFormat] {
        &[]
    }

    fn choose_formats(&self, offered: &[AudioFormat]) -> Vec<AudioFormat> {
        // Offer exactly one. Otherwise the server can switch to long PCM
        // blocks even when a low-latency compressed format is available.
        offered
            .iter()
            .filter_map(|f| Some((preference(f, self.aac_bytes_per_sec)?, f)))
            .min_by_key(|(key, _)| *key)
            .map(|(_, f)| f.clone())
            .into_iter()
            .collect()
    }

    fn wave(&mut self, format: &AudioFormat, timestamp: u32, bytes: Cow<'_, [u8]>) {
        let dispatched = Instant::now();
        let received = crate::worker::TUNNEL_READ.get().unwrap_or(dispatched);
        if bytes.is_empty() || bytes.len() > usize::from(u16::MAX) || preference(format, self.aac_bytes_per_sec).is_none() {
            return;
        }
        let data = match format.format {
            WaveFormat::AAC_MS if bytes.len() <= 4096 => WaveData::Aac(bytes.into_owned()),
            WaveFormat::OPUS if bytes.len() <= 4096 => WaveData::Opus(bytes.into_owned()),
            WaveFormat::PCM if bytes.len().is_multiple_of(usize::from(format.n_block_align)) => WaveData::Pcm {
                samples: bytes.chunks_exact(2).map(|p| i16::from_le_bytes([p[0], p[1]])).collect(),
                rate: format.n_samples_per_sec,
                channels: format.n_channels,
            },
            _ => return,
        };
        crate::lock(&self.callback)(Wave {
            received,
            dispatched,
            timestamp,
            data,
        });
    }

    fn set_volume(&mut self, _: VolumePdu) {}
    fn set_pitch(&mut self, _: PitchPdu) {}
    fn close(&mut self) {}
}

// ironrdp-connector 0.12 has only a playback boolean. Its blocking driver
// writes whole PDUs. For console playback, replace the first MCS SendDataRequest
// (Client Info) before TLS and drop this adapter after connection setup.
// Start with NO_AUDIO_PLAYBACK so a changed driver cannot enable redirection.
pub(crate) struct Handshake<S> {
    stream: S,
    pending_remote: bool,
}

impl<S> Handshake<S> {
    pub(crate) fn new(stream: S, pending_remote: bool) -> Self {
        Self { stream, pending_remote }
    }

    pub(crate) fn finish(self) -> Result<S, crate::Failure> {
        if self.pending_remote {
            return Err(crate::Failure::Other("Could not request remote console audio.".into()));
        }
        Ok(self.stream)
    }
}

impl<S: Read> Read for Handshake<S> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.stream.read(bytes)
    }
}

impl<S: Write> Write for Handshake<S> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.pending_remote
            && let Ok(X224(request)) = decode::<X224<SendDataRequest<'_>>>(bytes)
        {
            let invalid = || io::Error::other("Could not set remote console audio in RDP Client Info.");
            let mut info = decode::<ClientInfoPdu>(&request.user_data).map_err(|_| invalid())?;
            info.client_info.flags.remove(ClientInfoFlags::NO_AUDIO_PLAYBACK);
            info.client_info.flags.insert(ClientInfoFlags::REMOTE_CONSOLE_AUDIO);
            let mut output = WriteBuf::new();
            encode_send_data_request(request.initiator_id, request.channel_id, &info, &mut output).map_err(|_| invalid())?;
            self.stream.write_all(output.filled())?;
            self.pending_remote = false;
        } else {
            self.stream.write_all(bytes)?;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};

    fn receiver() -> (Sink, Receiver<Wave>) {
        let (tx, rx) = channel();
        let sink = Playback::Local(Box::new(move |wave| tx.send(wave).unwrap())).sink().unwrap();
        (sink, rx)
    }

    fn format(format: WaveFormat) -> AudioFormat {
        AudioFormat {
            format,
            n_channels: 2,
            n_samples_per_sec: if format == WaveFormat::OPUS { 48_000 } else { 44_100 },
            n_avg_bytes_per_sec: if format == WaveFormat::PCM { 176_400 } else { 12_000 },
            n_block_align: 4,
            bits_per_sample: 16,
            data: None,
        }
    }

    #[test]
    fn only_the_best_compatible_offer_is_returned() {
        let (sink, _) = receiver();
        let pcm = format(WaveFormat::PCM);
        let aac = format(WaveFormat::AAC_MS);
        let opus = format(WaveFormat::OPUS);
        let mut offers = vec![
            AudioFormat {
                n_avg_bytes_per_sec: 24_000,
                ..aac.clone()
            },
            AudioFormat {
                n_channels: 1,
                ..opus.clone()
            },
            AudioFormat {
                data: Some(vec![0; 257]),
                ..aac.clone()
            },
            AudioFormat {
                n_block_align: 0,
                ..pcm.clone()
            },
        ];
        assert!(sink.choose_formats(&offers).is_empty());
        for best in [pcm, aac, opus] {
            offers.push(best.clone());
            assert_eq!(sink.choose_formats(&offers), [best]);
        }
    }

    #[test]
    fn aac_bitrate_is_fixed_at_connect() {
        let fast = format(WaveFormat::AAC_MS);
        let slow = AudioFormat {
            n_avg_bytes_per_sec: 6_000,
            ..fast.clone()
        };
        let offers = [format(WaveFormat::PCM), fast.clone(), slow.clone()];
        assert_eq!(
            Playback::Local(Box::new(|_| {})).sink().unwrap().choose_formats(&offers),
            [fast]
        );
        assert_eq!(
            Playback::LocalSlow(Box::new(|_| {})).sink().unwrap().choose_formats(&offers),
            [slow]
        );
    }

    #[test]
    fn pcm_requires_whole_frames_and_preserves_sample_order() {
        let (mut sink, rx) = receiver();
        let pcm = format(WaveFormat::PCM);
        sink.wave(&pcm, 1, Cow::Owned(vec![0; 65536]));
        sink.wave(&pcm, 2, Cow::Borrowed(&[0, 1]));
        sink.wave(&pcm, 3, Cow::Borrowed(&[1, 2, 0, 128]));
        let wave = rx.try_recv().unwrap();
        assert_eq!(wave.timestamp, 3);
        assert!(matches!(wave.data, WaveData::Pcm { samples, rate: 44_100, channels: 2 } if samples == [513, i16::MIN]));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn compressed_packets_are_bounded_and_pass_through_unchanged() {
        let (mut sink, rx) = receiver();
        for tag in [WaveFormat::AAC_MS, WaveFormat::OPUS] {
            let f = format(tag);
            sink.wave(&f, 0, Cow::Borrowed(&[]));
            sink.wave(&f, 1, Cow::Owned(vec![0; 4097]));
            sink.wave(&f, 2, Cow::Borrowed(&[1, 2, 3]));
            let wave = rx.try_recv().unwrap();
            assert_eq!(wave.timestamp, 2);
            match (tag, wave.data) {
                (WaveFormat::AAC_MS, WaveData::Aac(v)) | (WaveFormat::OPUS, WaveData::Opus(v)) => assert_eq!(v, [1, 2, 3]),
                _ => panic!("wrong audio codec"),
            }
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn remote_requires_client_info() {
        let mut stream = Handshake::new(Vec::new(), true);
        stream.write_all(b"earlier handshake").unwrap();
        assert_eq!(stream.stream, b"earlier handshake");
        let mut output = WriteBuf::new();
        encode_send_data_request(
            1002,
            1003,
            &ironrdp_pdu::rdp::headers::BasicSecurityHeader {
                flags: ironrdp_pdu::rdp::headers::BasicSecurityHeaderFlags::LICENSE_PKT,
            },
            &mut output,
        )
        .unwrap();
        assert!(stream.write_all(output.filled()).is_err());
        assert!(stream.finish().is_err());
    }
}
