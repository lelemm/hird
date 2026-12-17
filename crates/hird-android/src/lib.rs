//! The HIRD window controller as an Android native library (`libhird_android.so`,
//! docs/14-android.md).
//!
//! The Compose app (`android/`) draws the view frames of the same controller that drives the
//! Android window controller ([`hird_app::view_protocol`]); only the transport differs: commands and
//! frames cross JNI instead of a pipe. The Kotlin side is
//!
//! ```kotlin
//! package dev.hird.android.core
//! object NativeController {
//!     external fun start(configJson: String): Long
//!     external fun command(handle: Long, json: String)
//!     external fun pollFrame(handle: Long): String?
//!     external fun waitFrame(handle: Long, timeoutMs: Long): String?
//!     external fun stop(handle: Long)
//! }
//! ```
//!
//! - `start` takes `{"mode": "demo"|"hub", "scenario": "fleet"|"fresh", "theme":
//!   "dark"|"light"|"system", "hubAddress": "host:port", "dataDir": "/data/…"}` (`scenario`
//!   for `demo`, `hubAddress` and `dataDir` for `hub`; optional `"input": "touch"|"pointer"`,
//!   default `touch`, changeable later with the `shell.inputMode` command; optional
//!   `"requests": false` to leave out the hub's request list, `shell.requests`, on by default;
//!   `"browserHost": true` when the installed WebView supports the features in `core/BrowserHost.kt`;
//!   off by default, and then no browser action is offered, as in a build without one) and returns a handle (never 0). A bad
//!   config throws `IllegalArgumentException`.
//! - `command` queues one `{"command": …, "payload": …}` and never blocks. A malformed command
//!   throws `IllegalArgumentException`; a command to a stopped or unknown handle is dropped.
//! - `pollFrame` returns the next view frame or `null`, without blocking (it always returns
//!   `null` while a blocking `waitFrame` call holds the frame channel lock); `waitFrame` waits
//!   up to `timeoutMs` for one, or blocks until the next frame or controller stop when
//!   `timeoutMs < 0`. The last frame of a controller is `{"stopped": {"error": …}}`.
//! - `stop` ends the controller and waits for it (drafts are flushed to the hub first). The
//!   handle is then unknown: later calls with it return `null` or do nothing.
//!
//! Several controllers run at once, one per hub (docs/14-android.md#several-hubs): each has
//! its own attach, its own `dataDir` (refused when another live controller has it) and its
//! own frames. The shell view's `hub` names the hub (`id`, `name`, `address`).
//!
//! The controller's platform hooks call back into `dev.hird.android.core.PlatformBridge`
//! (`bridge`), installed at the first `start` and shared by every controller: each hook is a
//! blocking call on the asking controller's own worker thread, so its answer returns to that
//! controller and needs no handle.
//!
//! Handles are keys into a table, not pointers, so a `waitFrame` that races a `stop` on another
//! thread is safe: it finishes on the controller it already holds.

mod bridge;
#[cfg(all(target_os = "android", debug_assertions))]
mod teams_media;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use hird_app::view_protocol::{Mode, Options, ViewController};
use hird_core::demo::Scenario;

/// `start`'s JSON.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    mode: String,
    #[serde(default)]
    scenario: Option<String>,
    #[serde(default)]
    theme: Option<String>,
    #[serde(default)]
    hub_address: Option<String>,
    #[serde(default)]
    expected_hub_id: Option<String>,
    #[serde(default)]
    client_hostname: Option<String>,
    #[serde(default)]
    data_dir: Option<String>,
    #[serde(default)]
    startup_dir: Option<PathBuf>,
    #[serde(default)]
    input: Option<String>,
    #[serde(default)]
    requests: Option<bool>,
    #[serde(default)]
    browser_host: Option<bool>,
    /// Whether the app draws text with custom fonts (P445). The Android app does not: it lists
    /// the hub's fonts without copying them. Absent: it does.
    #[serde(default)]
    custom_fonts: Option<bool>,
}

fn options(json: &str) -> Result<Options, String> {
    let c: Config = serde_json::from_str(json).map_err(|e| format!("bad controller config: {e}"))?;
    let mode = match c.mode.as_str() {
        "demo" => Mode::Demo(match c.scenario.as_deref() {
            None | Some("fleet") => Scenario::Fleet,
            Some("fresh") => Scenario::Fresh,
            Some("tools") => Scenario::ToolShowcase,
            Some(other) => return Err(format!("unknown demo scenario {other:?} (fleet, fresh or tools)")),
        }),
        "hub" => Mode::Hub {
            expected_hub_id: c.expected_hub_id,
            startup_dir: c.startup_dir,
            client_hostname: c.client_hostname,
            address: c.hub_address.filter(|a| !a.is_empty()).ok_or("hub mode needs hubAddress (host:port)")?,
            data_dir: PathBuf::from(c.data_dir.filter(|d| !d.is_empty()).ok_or("hub mode needs dataDir")?),
        },
        other => return Err(format!("unknown mode {other:?} (demo or hub)")),
    };
    // A phone is a touch screen unless the app says a mouse is in use.
    let input = c.input.unwrap_or_else(|| "touch".into());
    // The app raises its own notifications from the hub's request list unless told not to.
    let requests = c.requests.unwrap_or(true);
    Ok(Options { mode, theme: c.theme.unwrap_or_else(|| "dark".into()), input, requests, platform: "android".into(), browser_host: c.browser_host.unwrap_or(false), custom_fonts: c.custom_fonts.unwrap_or(true) })
}

struct Live {
    controller: Arc<ViewController>,
    /// A hub controller's `dataDir`: no two live controllers share one.
    data_dir: Option<PathBuf>,
    /// Being stopped: no longer handed out, but its `dataDir` is still in use until it ends.
    stopping: bool,
}

struct Table {
    next: i64,
    live: BTreeMap<i64, Live>,
}

static CONTROLLERS: Mutex<Table> = Mutex::new(Table { next: 0, live: BTreeMap::new() });
/// Signalled when a controller has ended and left the table.
static ENDED: std::sync::Condvar = std::sync::Condvar::new();
/// How long a start waits for a controller still on its `dataDir` to end (Retry and a hub
/// move stop the old one and start the new one at once, on different threads).
const DATA_DIR_WAIT: Duration = Duration::from_secs(10);

fn get(handle: i64) -> Option<Arc<ViewController>> {
    CONTROLLERS.lock().ok()?.live.get(&handle).filter(|l| !l.stopping).map(|l| l.controller.clone())
}

/// Starts a controller; the handle is never 0. Several run at once, one per hub (docs/
/// 14-android.md#several-hubs), each with its own `dataDir`: a second live controller on a
/// `dataDir` already in use is refused, as its device drafts would overwrite the first's.
pub fn start(config: &str) -> Result<i64, String> {
    let options = options(config)?;
    let data_dir = match &options.mode {
        Mode::Hub { data_dir, .. } => Some(data_dir.clone()),
        Mode::Demo(_) => None,
    };
    // The table stays locked while the controller starts (it returns at once), so two starts
    // on one dataDir cannot both pass the check.
    let table = CONTROLLERS.lock().map_err(|_| "internal error")?;
    let holder = |table: &mut Table, stopping: bool| data_dir.as_ref().is_some_and(|dir|
        table.live.values().any(|l| l.data_dir.as_ref() == Some(dir) && (l.stopping || !stopping)));
    let in_use = |table: &mut Table| holder(table, false);
    // A controller ending on this dataDir is waited for: it flushes the device drafts the new
    // one reads. A live one refuses at once.
    let (mut table, _) = ENDED.wait_timeout_while(table, DATA_DIR_WAIT, |table| holder(table, true)).map_err(|_| "internal error")?;
    if let Some(dir) = &data_dir
        && in_use(&mut table)
    {
        return Err(format!("the dataDir {} is already in use by another controller", dir.display()));
    }
    let controller = ViewController::start(options).map_err(|e| format!("could not start the controller: {e}"))?;
    table.next += 1;
    let handle = table.next;
    table.live.insert(handle, Live { controller: Arc::new(controller), data_dir, stopping: false });
    Ok(handle)
}

/// Queues one command. `Err` only for a malformed command; an unknown handle drops it.
pub fn command(handle: i64, json: &str) -> Result<(), String> {
    match get(handle) {
        Some(c) => match c.command(json) {
            Err(e) if e.starts_with("not a command") => Err(e),
            _ => Ok(()),
        },
        None => Ok(()),
    }
}

/// The next frame, without blocking.
pub fn poll_frame(handle: i64) -> Option<String> {
    get(handle)?.try_frame()
}

/// The next frame, waiting up to `timeout_ms`, or indefinitely when `timeout_ms < 0`
/// (returning `None` once the controller has stopped and its last frame was taken).
pub fn wait_frame(handle: i64, timeout_ms: i64) -> Option<String> {
    let controller = get(handle)?;
    if timeout_ms < 0 {
        return controller.next_frame();
    }
    let timeout = Duration::from_millis(u64::try_from(timeout_ms).unwrap_or(0));
    let frame = controller.wait_frame(timeout);
    // A loop that has ended answers at once: still a wait, or a caller that polls
    // with a finite timeout would spin a core until it stops the controller.
    if frame.is_none() && controller.ended() {
        std::thread::sleep(timeout);
    }
    frame
}

/// Ends the controller and forgets the handle. Its `dataDir` stays taken until it has ended
/// (its last drafts are written), so a controller started on it meanwhile waits.
pub fn stop(handle: i64) {
    let controller = CONTROLLERS.lock().ok().and_then(|mut t| {
        let l = t.live.get_mut(&handle).filter(|l| !l.stopping)?;
        l.stopping = true;
        Some(l.controller.clone())
    });
    if let Some(controller) = controller {
        controller.stop();
        if let Ok(mut t) = CONTROLLERS.lock() {
            t.live.remove(&handle);
        }
        ENDED.notify_all();
    }
}

/// The JNI symbols of `dev.hird.android.core.NativeController`. Each one converts its
/// arguments, calls the safe function above inside `catch_unwind` (an unwinding panic must not
/// cross into the JVM), and turns an error into a Java exception.
#[allow(unsafe_code, reason = "JNI entry points and the checked copy into a JVM-owned direct buffer")]
pub mod exports {
    #[cfg(feature = "media-scene")]
    mod media;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use jni::JNIEnv;
    use jni::objects::{JObject, JString};
    use jni::sys::{jlong, jstring};

    const ILLEGAL_ARGUMENT: &str = "java/lang/IllegalArgumentException";
    const ILLEGAL_STATE: &str = "java/lang/IllegalStateException";

    fn guarded<T>(env: &mut JNIEnv<'_>, fallback: T, f: impl FnOnce(&mut JNIEnv<'_>) -> T) -> T {
        match catch_unwind(AssertUnwindSafe(|| f(env))) {
            Ok(value) => value,
            Err(_) => {
                let _ = env.throw_new(ILLEGAL_STATE, "the HIRD controller panicked");
                fallback
            }
        }
    }

    fn read(env: &mut JNIEnv<'_>, s: &JString<'_>) -> Option<String> {
        match env.get_string(s) {
            Ok(s) => Some(s.into()),
            Err(e) => {
                let _ = env.throw_new(ILLEGAL_ARGUMENT, format!("not a string: {e}"));
                None
            }
        }
    }

    fn frame(env: &mut JNIEnv<'_>, frame: Option<String>) -> jstring {
        let Some(frame) = frame else { return std::ptr::null_mut() };
        env.new_string(frame).map_or(std::ptr::null_mut(), jni::objects::JString::into_raw)
    }

    #[cfg(all(target_os = "android", debug_assertions))]
    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_hird_android_core_NativeController_teamsMediaSynthetic(
        mut env: JNIEnv<'_>,
        _this: JObject<'_>,
        host: JObject<'_>,
        codec: jni::objects::JClass<'_>,
    ) {
        guarded(&mut env, (), |env| {
            if let Err(error) = super::teams_media::synthetic(env, &host, &codec) {
                let _ = env.throw_new(ILLEGAL_STATE, error.to_string());
            }
        });
    }

    /// JVM-owned storage: no native address can outlive its allocation.
    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_hird_android_core_NativeController_desktopTile(
        mut env: JNIEnv<'_>, _this: JObject<'_>, handle: jlong,
    ) -> jni::sys::jobject {
        guarded(&mut env, std::ptr::null_mut(), |env| {
            let Some((header, pixels)) = super::get(handle).and_then(|c| c.desktop_tile()) else {
                return std::ptr::null_mut();
            };
            tile_buffer(env, &header, &pixels)
        })
    }

    /// The browser cast's tile picture (P748), as `desktopTile`.
    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_hird_android_core_NativeController_castTile(
        mut env: JNIEnv<'_>, _this: JObject<'_>, handle: jlong,
    ) -> jni::sys::jobject {
        guarded(&mut env, std::ptr::null_mut(), |env| {
            let Some((header, pixels)) = super::get(handle).and_then(|c| c.cast_tile()) else {
                return std::ptr::null_mut();
            };
            tile_buffer(env, &header, &pixels)
        })
    }

    fn tile_buffer(env: &mut JNIEnv<'_>, header: &[u8], pixels: &[u8]) -> jni::sys::jobject {
        let len = header.len() + pixels.len();
        let buffer = env.call_static_method("java/nio/ByteBuffer", "allocateDirect",
            "(I)Ljava/nio/ByteBuffer;", &[jni::objects::JValue::Int(i32::try_from(len).expect("bounded tile"))])
            .and_then(|v| v.l()).expect("direct buffer");
        let buffer = jni::objects::JByteBuffer::from(buffer);
        let ptr = env.get_direct_buffer_address(&buffer).expect("direct address");
        assert_eq!(env.get_direct_buffer_capacity(&buffer).ok(), Some(len));
        // SAFETY: fresh direct buffer, exclusively held by this local reference,
        // with capacity checked above. No pointer is retained across JNI calls.
        unsafe {
            std::ptr::copy_nonoverlapping(header.as_ptr(), ptr, header.len());
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), ptr.add(header.len()), pixels.len());
        }
        buffer.into_raw()
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_hird_android_core_NativeController_start<'l>(
        mut env: JNIEnv<'l>,
        _this: JObject<'l>,
        config: JString<'l>,
    ) -> jlong {
        guarded(&mut env, 0, |env| {
            let Some(config) = read(env, &config) else { return 0 };
            // The platform hooks (file pickers, clipboard, opening links), from this Java
            // thread so the app's class loader finds `PlatformBridge`.
            super::bridge::install(env);
            match super::start(&config) {
                Ok(handle) => handle,
                Err(e) => {
                    let _ = env.throw_new(ILLEGAL_ARGUMENT, e);
                    0
                }
            }
        })
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_hird_android_core_NativeController_command<'l>(
        mut env: JNIEnv<'l>,
        _this: JObject<'l>,
        handle: jlong,
        json: JString<'l>,
    ) {
        guarded(&mut env, (), |env| {
            let Some(json) = read(env, &json) else { return };
            if let Err(e) = super::command(handle, &json) {
                let _ = env.throw_new(ILLEGAL_ARGUMENT, e);
            }
        });
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_hird_android_core_NativeController_pollFrame<'l>(
        mut env: JNIEnv<'l>,
        _this: JObject<'l>,
        handle: jlong,
    ) -> jstring {
        guarded(&mut env, std::ptr::null_mut(), |env| frame(env, super::poll_frame(handle)))
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_hird_android_core_NativeController_waitFrame<'l>(
        mut env: JNIEnv<'l>,
        _this: JObject<'l>,
        handle: jlong,
        timeout_ms: jlong,
    ) -> jstring {
        guarded(&mut env, std::ptr::null_mut(), |env| frame(env, super::wait_frame(handle, timeout_ms)))
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_hird_android_core_NativeController_resolveUpdate<'l>(
        mut env: JNIEnv<'l>,
        _this: JObject<'l>,
        build: JString<'l>,
    ) -> jstring {
        guarded(&mut env, std::ptr::null_mut(), |env| {
            let build = if build.is_null() { None } else {
                let Some(build) = read(env, &build) else { return std::ptr::null_mut() };
                Some(build)
            };
            match hird_app::view_protocol::resolve_android_update(build.as_deref()) {
                Ok(result) => frame(env, Some(result)),
                Err(e) => {
                    let _ = env.throw_new(ILLEGAL_STATE, e);
                    std::ptr::null_mut()
                }
            }
        })
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_hird_android_core_NativeController_ongoing<'l>(
        mut env: JNIEnv<'l>,
        _this: JObject<'l>,
        hubs: JString<'l>,
    ) -> jstring {
        guarded(&mut env, std::ptr::null_mut(), |env| {
            let Some(hubs) = read(env, &hubs) else { return std::ptr::null_mut() };
            frame(env, Some(hird_core::ongoing::notification(&hubs).to_string()))
        })
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_hird_android_core_NativeController_updateOffers<'l>(
        mut env: JNIEnv<'l>,
        _this: JObject<'l>,
        own: JString<'l>,
        hubs: JString<'l>,
        latest: JString<'l>,
    ) -> jstring {
        guarded(&mut env, std::ptr::null_mut(), |env| {
            let Some(own) = read(env, &own) else { return std::ptr::null_mut() };
            let Some(hubs) = read(env, &hubs) else { return std::ptr::null_mut() };
            let latest = if latest.is_null() { None } else {
                let Some(latest) = read(env, &latest) else { return std::ptr::null_mut() };
                Some(latest)
            };
            let hubs: Vec<hird_core::update::HubBuild> = match serde_json::from_str(&hubs) {
                Ok(hubs) => hubs,
                Err(e) => {
                    let _ = env.throw_new(ILLEGAL_ARGUMENT, format!("invalid update observations: {e}"));
                    return std::ptr::null_mut();
                }
            };
            let offers = hird_core::update::coordinate(&own, hubs, latest.as_deref());
            frame(env, serde_json::to_string(&offers).ok())
        })
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_hird_android_core_NativeController_stop<'l>(
        mut env: JNIEnv<'l>,
        _this: JObject<'l>,
        handle: jlong,
    ) {
        guarded(&mut env, (), |_| super::stop(handle));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configs_are_read_or_refused_with_a_reason() {
        assert!(matches!(options(r#"{"mode":"demo"}"#).unwrap().mode, Mode::Demo(Scenario::Fleet)));
        assert!(matches!(options(r#"{"mode":"demo","scenario":"fresh","theme":"light"}"#).unwrap().mode, Mode::Demo(Scenario::Fresh)));
        let hub = options(r#"{"mode":"hub","hubAddress":"desk.tailnet.ts.net:7461","dataDir":"/data/x"}"#).unwrap();
        assert!(matches!(hub.mode, Mode::Hub { ref address, .. } if address == "desk.tailnet.ts.net:7461"));
        assert!(options(r#"{"mode":"hub","dataDir":"/data/x"}"#).unwrap_err().contains("hubAddress"));
        assert!(options(r#"{"mode":"hub","hubAddress":"h:1"}"#).unwrap_err().contains("dataDir"));
        assert!(hub.custom_fonts, "an embedder that does not say draws custom fonts");
        assert!(!options(r#"{"mode":"demo","customFonts":false}"#).unwrap().custom_fonts);
        assert!(options(r#"{"mode":"window"}"#).is_err());
        assert!(options("nope").is_err());
    }

    #[test]
    fn controllers_run_side_by_side_but_never_on_one_data_dir() {
        // Nothing answers on port 1: the controllers keep trying, which is all this needs.
        let root = std::env::temp_dir().join(format!("hird-android-{}", std::process::id()));
        let config = |d: &std::path::Path| json_config(d);
        let a = start(&config(&root)).unwrap();
        let nested = root.join("hubs/1");
        let b = start(&config(&nested)).unwrap();
        assert_ne!(a, b);
        assert!(start(&config(&root)).unwrap_err().contains("already in use"));
        assert!(wait_frame(a, 60_000).is_some() && wait_frame(b, 60_000).is_some());
        stop(a);
        // Once stopped, its folder is free again.
        let c = start(&config(&root)).unwrap();
        stop(b);
        stop(c);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn json_config(dir: &std::path::Path) -> String {
        serde_json::json!({ "mode": "hub", "hubAddress": "127.0.0.1:1", "dataDir": dir }).to_string()
    }

    #[test]
    fn a_demo_controller_runs_through_its_handle_and_a_stopped_handle_is_inert() {
        let handle = start(r#"{"mode":"demo","scenario":"fleet","theme":"dark"}"#).unwrap();
        assert_ne!(handle, 0);
        let first: serde_json::Value = serde_json::from_str(&wait_frame(handle, 60_000).unwrap()).unwrap();
        assert!(first["views"]["sidebar"].is_object());
        assert!(command(handle, "{").is_err());
        command(handle, r#"{"command":"shell.settings","payload":{}}"#).unwrap();
        stop(handle);
        assert!(poll_frame(handle).is_none());
        assert!(wait_frame(handle, 10).is_none());
        assert!(wait_frame(handle, -1).is_none());
        command(handle, r#"{"command":"shell.settings","payload":{}}"#).unwrap();
        stop(handle);
    }

    #[test]
    fn blocking_wait_frame_delivers_frames_and_unblocks_on_stop() {
        let handle = start(r#"{"mode":"demo","scenario":"fresh","theme":"dark"}"#).unwrap();
        let first = wait_frame(handle, -1).expect("first frame arrives");
        assert!(first.contains("\"views\""));
        let controller = get(handle).expect("live controller");
        let reader = std::thread::spawn(move || {
            let mut saw_stopped = false;
            while let Some(frame) = controller.next_frame() {
                if frame.contains("\"stopped\"") {
                    saw_stopped = true;
                }
            }
            saw_stopped
        });
        std::thread::sleep(Duration::from_millis(50));
        stop(handle);
        assert!(reader.join().unwrap(), "blocking reader saw the stopped frame and exited without polling");
    }
}
