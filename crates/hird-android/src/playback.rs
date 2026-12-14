//! Device calls run on Android's single desktop playback worker. No native
//! pointer crosses JNI. AAudio owns the callback thread and borrows Output
//! only from start until close. AudioTrack pulls fixed blocks on the worker.
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use hird_app::desktop_audio::Output;
use jni::JNIEnv;
use jni::objects::{JObject, JShortArray};
use jni::sys::{jboolean, jint, jlong};

use super::exports::guarded;

pub(super) fn diagnostics(line: &str) {
    use std::ffi::{CString, c_char};
    #[link(name = "log")]
    unsafe extern "C" {
        fn __android_log_write(priority: i32, tag: *const c_char, text: *const c_char) -> i32;
    }
    if let Ok(text) = CString::new(line) {
        // SAFETY: both strings are NUL-terminated and live through the call.
        unsafe { __android_log_write(3, c"HirdDesktopAudio".as_ptr(), text.as_ptr()) };
    }
}

type Handle = *mut c_void;
const LOW_LATENCY: i32 = 12;
const PCM_I16: i32 = 1;
const CAPTURE_NONE: i32 = 3;

// NDK aaudio/AAudio.h, API 29 (the application's minimum).
#[link(name = "aaudio")]
unsafe extern "C" {
    fn AAudio_createStreamBuilder(builder: *mut Handle) -> i32;
    fn AAudioStreamBuilder_setChannelCount(builder: Handle, channels: i32);
    fn AAudioStreamBuilder_setFormat(builder: Handle, format: i32);
    fn AAudioStreamBuilder_setPerformanceMode(builder: Handle, mode: i32);
    fn AAudioStreamBuilder_setAllowedCapturePolicy(builder: Handle, policy: i32);
    fn AAudioStreamBuilder_setDataCallback(
        builder: Handle,
        callback: unsafe extern "C" fn(Handle, Handle, Handle, i32) -> i32,
        user: Handle,
    );
    fn AAudioStreamBuilder_setErrorCallback(
        builder: Handle,
        callback: unsafe extern "C" fn(Handle, Handle, i32),
        user: Handle,
    );
    fn AAudioStreamBuilder_openStream(builder: Handle, stream: *mut Handle) -> i32;
    fn AAudioStreamBuilder_delete(builder: Handle) -> i32;
    fn AAudioStream_getPerformanceMode(stream: Handle) -> i32;
    fn AAudioStream_getChannelCount(stream: Handle) -> i32;
    fn AAudioStream_getSampleRate(stream: Handle) -> i32;
    fn AAudioStream_getFramesPerBurst(stream: Handle) -> i32;
    fn AAudioStream_setBufferSizeInFrames(stream: Handle, frames: i32) -> i32;
    fn AAudioStream_requestStart(stream: Handle) -> i32;
    fn AAudioStream_close(stream: Handle) -> i32;
}

struct Context {
    output: Arc<Output>,
    failed: AtomicBool,
}

unsafe extern "C" fn render(stream: Handle, user: Handle, data: Handle, frames: i32) -> i32 {
    // SAFETY: AAudio supplies frames of the requested interleaved stereo
    // i16 format. The callback exclusively fills them while the stream is live.
    unsafe {
        let context = &*user.cast::<Context>();
        let channels = AAudioStream_getChannelCount(stream);
        if !matches!(channels, 1 | 2) || frames < 0 || data.is_null() {
            context.failed.store(true, Ordering::Release);
            return 1;
        }
        let count = frames as usize * channels as usize;
        // Treat an output-only device buffer as uninitialized until this point.
        data.cast::<i16>().write_bytes(0, count);
        let samples = std::slice::from_raw_parts_mut(data.cast::<i16>(), count);
        context.output.render(
            samples,
            AAudioStream_getSampleRate(stream) as u32,
            channels as u16,
        );
    }
    0 // AAUDIO_CALLBACK_RESULT_CONTINUE
}

unsafe extern "C" fn error(_: Handle, user: Handle, _: i32) {
    // SAFETY: same lifetime as render. The worker does the close and restart.
    unsafe {
        (*user.cast::<Context>())
            .failed
            .store(true, Ordering::Release)
    };
}

struct Device {
    context: Arc<Context>,
    stream: Handle,
}

impl Device {
    fn open(&mut self) -> bool {
        let mut builder = null_mut();
        let user = std::ptr::from_ref(self.context.as_ref()).cast_mut().cast();
        // SAFETY: worker exclusively owns the builder and stream. Use the
        // default media output and its native rate. The shared callback context
        // stays at a stable address through close, including on failed starts.
        unsafe {
            if AAudio_createStreamBuilder(&mut builder) != 0 {
                return false;
            }
            AAudioStreamBuilder_setChannelCount(builder, 2);
            AAudioStreamBuilder_setFormat(builder, PCM_I16);
            AAudioStreamBuilder_setPerformanceMode(builder, LOW_LATENCY);
            AAudioStreamBuilder_setAllowedCapturePolicy(builder, CAPTURE_NONE);
            AAudioStreamBuilder_setDataCallback(builder, render, user);
            AAudioStreamBuilder_setErrorCallback(builder, error, user);
            let mut stream = null_mut();
            let result = AAudioStreamBuilder_openStream(builder, &mut stream);
            AAudioStreamBuilder_delete(builder);
            if result != 0 {
                return false;
            }
            if AAudioStream_getPerformanceMode(stream) == LOW_LATENCY
                && matches!(AAudioStream_getChannelCount(stream), 1 | 2)
            {
                let burst = AAudioStream_getFramesPerBurst(stream);
                if burst > 0 {
                    AAudioStream_setBufferSizeInFrames(stream, burst.saturating_mul(2));
                }
                if AAudioStream_requestStart(stream) == 0 {
                    self.stream = stream;
                    return true;
                }
            }
            AAudioStream_close(stream);
            false
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.context.output.set_focus(false);
        if !self.stream.is_null() {
            // SAFETY: unique owner. Close waits for callbacks before freeing context.
            unsafe { AAudioStream_close(self.stream) };
        }
    }
}

thread_local! {
    static DEVICE: RefCell<Option<Device>> = const { RefCell::new(None) };
}

/// -1 controller gone, 0 AudioTrack, 1 AAudio.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_hird_android_core_NativeController_desktopAudioStart(
    mut env: JNIEnv<'_>,
    _: JObject<'_>,
    handle: jlong,
    try_native: jboolean,
) -> jint {
    guarded(&mut env, -1, |_| {
        DEVICE.with_borrow_mut(|slot| {
            *slot = None;
            let Some(controller) = super::get(handle) else {
                return -1;
            };
            let output = controller.desktop_audio();
            output.set_focus(true);
            let device = slot.insert(Device {
                context: Arc::new(Context {
                    output,
                    failed: AtomicBool::new(false),
                }),
                stream: null_mut(),
            });
            let native = try_native != 0 && device.open();
            device.context.output.android_device(native);
            i32::from(native)
        })
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_hird_android_core_NativeController_desktopAudioStop(
    mut env: JNIEnv<'_>,
    _: JObject<'_>,
) {
    guarded(&mut env, (), |_| {
        DEVICE.with_borrow_mut(|slot| *slot = None)
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_hird_android_core_NativeController_desktopAudioHealthy(
    mut env: JNIEnv<'_>,
    _: JObject<'_>,
) -> jboolean {
    guarded(&mut env, 0, |_| {
        DEVICE.with_borrow(|slot| {
            u8::from(
                slot.as_ref()
                    .is_some_and(|d| !d.context.failed.load(Ordering::Acquire)),
            )
        })
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_hird_android_core_NativeController_desktopAudioRead(
    mut env: JNIEnv<'_>,
    _: JObject<'_>,
    block: JShortArray<'_>,
) -> jboolean {
    guarded(&mut env, 0, |env| {
        DEVICE.with_borrow(|slot| {
            let Some(device) = slot.as_ref().filter(|d| d.stream.is_null()) else {
                return 0;
            };
            let mut scratch = [0_i16; 960];
            let (samples, channels) = match env.get_array_length(&block) {
                Ok(480) => (&mut scratch[..480], 1),
                Ok(960) => (&mut scratch[..], 2),
                _ => return 0,
            };
            device.context.output.render(samples, 48_000, channels);
            u8::from(env.set_short_array_region(&block, 0, samples).is_ok())
        })
    })
}
