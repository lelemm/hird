//! Developer scene only. One worker owns the receiver and a reusable direct
//! buffer. JNI never puts a native address in a Java handle.
use super::guarded;
use hird_core::desktop_media::{MediaLayer, Placement, Presentation, Rect, Synthetic, Viewport};
use hird_core::desktop_media::{half, reduction};
use jni::JNIEnv;
use jni::objects::{JByteBuffer, JFloatArray, JObject, JValue};
use jni::sys::{jboolean, jint, jlong};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

#[unsafe(no_mangle)]
pub(super) extern "system" fn Java_dev_hird_android_ui_DesktopMedia_runSource(
    mut env: JNIEnv<'_>,
    receiver: JObject<'_>,
    width: jint,
    height: jint,
    fps: jint,
    streams: jint,
    scripted: jboolean,
    diagnostics: jboolean,
) -> jlong {
    guarded(&mut env, 0, |env| {
        let config = Synthetic {
            width: width.try_into().unwrap_or_default(),
            height: height.try_into().unwrap_or_default(),
            fps: fps.try_into().unwrap_or_default(),
            streams: streams.try_into().unwrap_or_default(),
            burst: 1,
        };
        // Both clocks are monotonic. Anchor publication times in Java's
        // domain with the shortest bracket around nanoTime, before startup.
        let mut anchor = Instant::now();
        let mut nanos = 0;
        if diagnostics != 0 {
            let mut span = Duration::MAX;
            for _ in 0..8 {
                let before = Instant::now();
                let Ok(now) = env
                    .call_static_method("java/lang/System", "nanoTime", "()J", &[])
                    .and_then(|v| v.j())
                else {
                    return 0;
                };
                let elapsed = before.elapsed();
                if elapsed < span {
                    span = elapsed;
                    anchor = before + elapsed / 2;
                    nanos = now;
                }
            }
        }
        let (send, wait) = mpsc::sync_channel(1);
        let wake: hird_core::desktop_media::Wake = Arc::new(move || {
            let _ = send.try_send(());
        });
        let source = if scripted == 0 {
            MediaLayer::synthetic(config, wake)
        } else {
            MediaLayer::synthetic_sequence(
                &[
                    (config, Duration::from_secs(2)),
                    (
                        Synthetic {
                            width: config.height,
                            height: config.width,
                            burst: 4,
                            ..config
                        },
                        Duration::from_secs(2),
                    ),
                    (Synthetic { burst: 0, ..config }, Duration::from_secs(4)),
                    (config, Duration::from_secs(2)),
                ],
                wake,
            )
        };
        let Ok(mut layer) = source else {
            return 0;
        };
        let start = std::time::Instant::now();
        let len = width * height * 4;
        let Ok(buffer) = env
            .call_static_method(
                "java/nio/ByteBuffer",
                "allocateDirect",
                "(I)Ljava/nio/ByteBuffer;",
                &[JValue::Int(len)],
            )
            .and_then(|v| v.l())
        else {
            return 0;
        };
        let buffer = JByteBuffer::from(buffer);
        let Ok(ptr) = env.get_direct_buffer_address(&buffer) else {
            return 0;
        };
        let Ok(capacity) = env.get_direct_buffer_capacity(&buffer) else {
            return 0;
        };
        let mut scratch = Vec::new();
        loop {
            // A timeout only checks shutdown on the worker. No UI wake or draw.
            let wake = wait.recv_timeout(Duration::from_millis(250));
            if !matches!(
                env.call_method(&receiver, "active", "()Z", &[])
                    .and_then(|v| v.z()),
                Ok(true)
            ) {
                break;
            }
            let remove = scripted != 0 && start.elapsed() >= Duration::from_secs(10);
            if remove {
                for slot in 0..config.streams {
                    layer.remove(slot, 1);
                }
            } else if wake.is_err() {
                continue;
            }
            let mut changed = false;
            for slot in 0..config.streams {
                let Some(frame) = layer.take(slot) else {
                    continue;
                };
                changed = true;
                let index = JValue::Int(i32::try_from(slot).expect("bounded slot"));
                match frame {
                    Presentation::Paused => {
                        if env
                            .call_method(&receiver, "pause", "(I)V", &[index])
                            .is_err()
                        {
                            return 0;
                        }
                    }
                    Presentation::Clear => {
                        if env
                            .call_method(&receiver, "clear", "(I)V", &[index])
                            .is_err()
                        {
                            return 0;
                        }
                    }
                    Presentation::Frame(f) => {
                        if f.rgba.len() > capacity {
                            return 0;
                        }
                        let target = env
                            .call_method(&receiver, "targetWidth", "(I)I", &[index])
                            .and_then(|v| v.i())
                            .unwrap_or(0);
                        let divisor = reduction(f.width, f.height, target);
                        // SAFETY: allocateDirect above, held by the local ref for
                        // this call. accept copies synchronously on this worker
                        // and never exposes the buffer. The size is checked above.
                        let dest = unsafe { std::slice::from_raw_parts_mut(ptr, f.rgba.len()) };
                        match divisor {
                            4 => {
                                scratch.resize(f.rgba.len() / 4, 0);
                                half(&f.rgba, &mut scratch, f.width as usize);
                                half(&scratch, dest, f.width as usize / 2);
                            }
                            2 => half(&f.rgba, dest, f.width as usize),
                            _ => dest.copy_from_slice(&f.rgba),
                        }
                        let ready = if diagnostics != 0 {
                            nanos.saturating_add(
                                i64::try_from(f.ready.duration_since(anchor).as_nanos())
                                    .unwrap_or(i64::MAX),
                            )
                        } else {
                            0
                        };
                        let ok = env.call_method(
                            &receiver,
                            "accept",
                            "(IIILjava/nio/ByteBuffer;JJJ)V",
                            &[
                                index,
                                JValue::Int(
                                    i32::try_from(f.width / divisor).expect("bounded width"),
                                ),
                                JValue::Int(
                                    i32::try_from(f.height / divisor).expect("bounded height"),
                                ),
                                JValue::Object(&buffer),
                                JValue::Long(i64::try_from(f.sequence).unwrap_or(i64::MAX)),
                                JValue::Long(
                                    i64::try_from(f.timestamp.as_millis()).unwrap_or(i64::MAX),
                                ),
                                JValue::Long(ready),
                            ],
                        );
                        layer.recycle(slot, f.generation, f.rgba);
                        if ok.is_err() {
                            return 0;
                        }
                    }
                }
            }
            if changed && env.call_method(&receiver, "publish", "()V", &[]).is_err() {
                break;
            }
            if remove {
                break;
            }
        }
        (0..config.streams)
            .map(|slot| i64::try_from(layer.produced(slot)).unwrap_or_default())
            .sum()
    })
}

/// In-place mapping avoids Java object allocation in onDraw. Android rotates
/// the whole window and recomputes picture geometry, so turns is always 0.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Desktop dimensions originate as bounded integers"
)]
#[unsafe(no_mangle)]
pub(super) extern "system" fn Java_dev_hird_android_ui_DesktopMedia_map(
    mut env: JNIEnv<'_>,
    _receiver: JObject<'_>,
    geometry: JFloatArray<'_>,
    mode: jint,
    width: jint,
    height: jint,
) -> jboolean {
    guarded(&mut env, 0, |env| {
        let mut g = [0.0; 16];
        if env.get_float_array_region(&geometry, 0, &mut g).is_err() {
            return 0;
        }
        let rect = |i: usize| Rect {
            x: g[i],
            y: g[i + 1],
            w: g[i + 2],
            h: g[i + 3],
        };
        let view = Viewport {
            area: Rect {
                x: 0.,
                y: 0.,
                w: g[0],
                h: g[1],
            },
            picture: rect(2),
            desktop: [g[6] as u32, g[7] as u32],
            turns: 0,
        };
        let placement = if mode == 0 {
            Placement::Floating(rect(8).clamped(view.area))
        } else {
            Placement::Desktop {
                rect: rect(8),
                clip: (mode == 2).then(|| rect(12)),
            }
        };
        let Some(mapped) = placement.map(view, [width as u32, height as u32]) else {
            return 0;
        };
        let d = mapped.dest;
        let c = mapped.clip;
        u8::from(
            env.set_float_array_region(&geometry, 0, &[d.x, d.y, d.w, d.h, c.x, c.y, c.w, c.h])
                .is_ok(),
        )
    })
}

/// Pre-encode two independent lossless full pictures so the sender's cost
/// stays out of steady-state viewer CPU. The Java worker waits for the real
/// DesktopView acknowledgement before decoding another.
#[unsafe(no_mangle)]
pub(super) extern "system" fn Java_dev_hird_android_ui_MediaScene_pictures(
    mut env: JNIEnv<'_>,
    receiver: JObject<'_>,
) {
    use hird_desktop_codec::{Decoder, Encoder, Rect};
    guarded(&mut env, (), |env| {
        let (width, height) = (1280u16, 720u16);
        let area = Rect {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        let frames = [32u8, 96].map(|level| {
            let pixels = [level, level + 8, level + 16, 255]
                .repeat(usize::from(width) * usize::from(height));
            Encoder::default()
                .encode(width, height, area, &pixels, true)
                .expect("valid crop")
                .expect("first frame")
        });
        let mut decoder = Decoder::default();
        let mut header = 1u32.to_le_bytes().to_vec();
        for v in [width, height, 0, 0, width, height] {
            header.extend(v.to_le_bytes());
        }
        for bytes in frames.iter().cycle() {
            let patch = decoder.decode(bytes).expect("valid picture");
            let raw = super::tile_buffer(env, &header, &patch.rgba);
            // SAFETY: tile_buffer returns one fresh local reference and gives
            // up ownership. Delete it each iteration of this long JNI call.
            let buffer = env.auto_local(unsafe { JObject::from_raw(raw) });
            if !matches!(
                env.call_method(
                    &receiver,
                    "picture",
                    "(Ljava/nio/ByteBuffer;)Z",
                    &[JValue::Object(&buffer)]
                )
                .and_then(|v| v.z()),
                Ok(true)
            ) {
                break;
            }
        }
    });
}
