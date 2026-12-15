//! Android's viewer-side media boundary. Invoked by instrumentation until the opener owns media.

use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JByteArray, JClass, JObject, JValue},
};
use slimcore_android::AndroidBackend;
use slimcore_core::{
    media::{AudioFormat, MediaBackend, MediaResult, PixelFormat, VideoFormat, VideoFrame},
    video::{Decoder, DisplayFrame, Encoder, Packet},
};
use std::{collections::VecDeque, sync::Arc, time::Duration};

const CODEC: &str = "Ldev/hird/android/core/TeamsVideoCodec;";
const FRAME: &str = "Ldev/hird/android/core/TeamsVideoCodec$Frame;";

/// A call-scoped Java MediaHost carries foreground, focus and capture consent.
struct DeviceFactory {
    backend: AndroidBackend,
    vm: Arc<JavaVM>,
    codec: GlobalRef,
}

impl DeviceFactory {
    fn new(env: &JNIEnv<'_>, host: &JObject<'_>, codec: &JClass<'_>) -> MediaResult<Self> {
        Ok(Self {
            backend: AndroidBackend::new(env, host)?,
            vm: Arc::new(env.get_java_vm()?),
            codec: env.new_global_ref(codec)?,
        })
    }

    fn media(&self) -> &dyn MediaBackend {
        &self.backend
    }

    fn encoder(&self, format: VideoFormat) -> MediaResult<Box<dyn Encoder>> {
        Ok(Box::new(self.codec(format, true)?))
    }

    fn decoder(&self, format: VideoFormat) -> MediaResult<Box<dyn Decoder>> {
        Ok(Box::new(self.codec(format, false)?))
    }

    fn codec(&self, format: VideoFormat, encode: bool) -> MediaResult<SystemAvc> {
        let fps = format
            .frame_rate_num
            .checked_div(format.frame_rate_den)
            .filter(|_| format.frame_rate_num % format.frame_rate_den == 0)
            .ok_or("Android AVC needs an integral frame rate")?;
        if format.pixel_format != PixelFormat::I420 {
            return Err("Android AVC needs I420".into());
        }
        let mut env = self.vm.attach_current_thread()?;
        let codec = env.with_local_frame(8, |env| {
            let args = [
                JValue::Bool(encode.into()),
                JValue::Int(format.width.try_into()?),
                JValue::Int(format.height.try_into()?),
                JValue::Int(fps.try_into()?),
            ];
            // A passed class retains the app's class loader on native media threads.
            let class: &JClass<'_> = self.codec.as_obj().into();
            let object = java(env, |env| {
                env.call_static_method(class, "open", format!("(ZIII){CODEC}"), &args)?
                    .l()
            })?;
            Ok::<_, slimcore_core::media::MediaError>(env.new_global_ref(object)?)
        })?;
        Ok(SystemAvc {
            vm: self.vm.clone(),
            codec,
            pending: VecDeque::new(),
            last: None,
        })
    }
}

struct SystemAvc {
    vm: Arc<JavaVM>,
    codec: GlobalRef,
    // MediaCodec uses microseconds and can return an earlier picture. Preserve the
    // original stream-relative Duration even when its fractional microsecond is lost in JNI.
    pending: VecDeque<(i64, Duration)>,
    last: Option<Duration>,
}

impl SystemAvc {
    fn process(&mut self, timestamp: Duration, bytes: &[u8]) -> MediaResult<Option<DisplayFrame>> {
        if self
            .last
            .is_some_and(|last| timestamp <= last || last.as_micros() == timestamp.as_micros())
        {
            return Ok(None);
        }
        if bytes.len() > 4 * 1024 * 1024 {
            return Err("Android AVC input exceeds 4 MiB".into());
        }
        let pts: i64 = timestamp.as_micros().try_into()?;
        let mut env = self.vm.attach_current_thread()?;
        let frame = env.with_local_frame(8, |env| {
            let input = env.byte_array_from_slice(bytes)?;
            let args = [JValue::Object(&input), JValue::Long(pts)];
            let image = java(env, |env| {
                env.call_method(
                    self.codec.as_obj(),
                    "process",
                    format!("([BJ){FRAME}"),
                    &args,
                )?
                .l()
            })?;
            if image.is_null() {
                return Ok(None);
            }
            let pts_out = env.call_method(&image, "getTimestampUs", "()J", &[])?.j()?;
            let width = env
                .call_method(&image, "getWidth", "()I", &[])?
                .i()?
                .try_into()?;
            let height = env
                .call_method(&image, "getHeight", "()I", &[])?
                .i()?
                .try_into()?;
            let output = JByteArray::from(env.call_method(&image, "getBytes", "()[B", &[])?.l()?);
            let bytes = env.convert_byte_array(output)?;
            Ok::<_, slimcore_core::media::MediaError>(Some((pts_out, width, height, bytes)))
        })?;
        self.last = Some(timestamp);
        self.pending.push_back((pts, timestamp));
        if self.pending.len() > 32 {
            self.pending.pop_front();
        }
        let Some((pts, width, height, rgba)) = frame else {
            return Ok(None);
        };
        while let Some((key, timestamp)) = self.pending.front().copied() {
            if key > pts {
                break;
            }
            self.pending.pop_front();
            if key == pts {
                return Ok(Some(DisplayFrame {
                    timestamp,
                    width,
                    height,
                    rgba,
                }));
            }
        }
        Ok(None)
    }
}

impl Encoder for SystemAvc {
    fn encode(&mut self, frame: VideoFrame) -> MediaResult<Option<Packet>> {
        Ok(self
            .process(frame.timestamp, &frame.bytes)?
            .map(|frame| Packet {
                timestamp: frame.timestamp,
                bytes: frame.rgba,
            }))
    }
}

impl Decoder for SystemAvc {
    fn decode_into(
        &mut self,
        packet: Packet,
        mut rgba: Vec<u8>,
    ) -> MediaResult<Option<DisplayFrame>> {
        let Some(mut frame) = self.process(packet.timestamp, &packet.bytes)? else {
            return Ok(None);
        };
        if rgba.capacity() >= frame.rgba.len() {
            rgba.clear();
            rgba.extend_from_slice(&frame.rgba);
            frame.rgba = rgba;
        }
        Ok(Some(frame))
    }
}

impl Drop for SystemAvc {
    fn drop(&mut self) {
        if let Ok(mut env) = self.vm.attach_current_thread() {
            let _ = java(&mut env, |env| {
                env.call_method(self.codec.as_obj(), "close", "()V", &[])?;
                Ok(())
            });
        }
    }
}

fn java<'local, T>(
    env: &mut JNIEnv<'local>,
    call: impl FnOnce(&mut JNIEnv<'local>) -> jni::errors::Result<T>,
) -> MediaResult<T> {
    let result = call(env);
    if env.exception_check()? {
        env.exception_clear()?;
        return Err("Android AVC codec operation failed".into());
    }
    Ok(result?)
}

/// Synthetic I420 to Annex B to RGBA, and a host with all device grants disabled.
/// Opens only MediaCodec, with no audio or camera I/O.
pub(super) fn synthetic(
    env: &JNIEnv<'_>,
    host: &JObject<'_>,
    codec: &JClass<'_>,
) -> MediaResult<()> {
    let factory = DeviceFactory::new(env, host, codec)?;
    let format = VideoFormat {
        width: 160,
        height: 120,
        frame_rate_num: 30,
        frame_rate_den: 1,
        pixel_format: PixelFormat::I420,
    };
    let audio = AudioFormat {
        sample_rate: 48_000,
        channels: 1,
    };
    if factory.media().open_microphone(None, audio).is_ok()
        || factory.media().open_speaker(None, audio).is_ok()
        || factory.media().open_camera(None, format).is_ok()
    {
        return Err("Android device opened without a call grant".into());
    }
    let mut encoder = factory.encoder(format)?;
    let mut decoder = factory.decoder(format)?;
    let pixels = (format.width * format.height) as usize;
    for n in 0..48 {
        let timestamp = Duration::from_nanos(n * 33_333_333 + 1);
        let mut bytes = vec![81; pixels];
        bytes.resize(pixels * 5 / 4, 90);
        bytes.resize(pixels * 3 / 2, 240);
        let Some(packet) = encoder.encode(VideoFrame { timestamp, bytes })? else {
            continue;
        };
        let Some(frame) = decoder.decode(packet)? else {
            continue;
        };
        let red = frame
            .rgba
            .chunks_exact(4)
            .all(|p| p[0] > 185 && p[1] < 50 && p[2] < 50 && p[3] == 255);
        if frame.rgba.len() != pixels * 4
            || (frame.width, frame.height) != (format.width, format.height)
            || frame.timestamp.as_nanos() % 33_333_333 != 1
            || !red
        {
            return Err("system AVC round trip changed the picture or timestamp".into());
        }
        return Ok(());
    }
    Err("system AVC round trip did not produce a picture".into())
}
