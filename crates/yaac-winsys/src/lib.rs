//! # yaac-winsys
//!
//! The only place YAAC calls the Windows API directly. Every other crate forbids `unsafe`;
//! this one wraps the few calls Windows needs in safe functions and is empty on every other
//! platform.
//!
//! | Function | Used by |
//! | --- | --- |
//! | [`attach_parent_console`] | `yaac.exe` is a GUI-subsystem program (no console window pops up); `yaac hub` and `--screenshots` reattach to the terminal they were started from. |
//! | [`current_user_sid`] | The attach pipe's name and access control. |
//! | [`create_pipe_server`] | The hub's attach pipe: one instance, accessible only to the current user, never to remote clients. |
//! | [`owned_by_current_user`] | The window checks the pipe it opened belongs to its own user (no squatting by another user). |
//! | [`open_url`] | Opening a pull request's page in the default browser (D119): `ShellExecuteW` with the `open` verb, from a worker thread. |
//! | [`claim_window_instance`], [`WindowInstance`] | One window per user session: a second `yaac` shows the running window (it may be hidden in the tray, D127) and exits. |
//! | [`listen_named_event`], [`signal_named_event`], [`named_event_exists`] | `yaac quit` (the installer) asks the window to close and waits until it has. |
//! | [`user_ui_language`] | The default language of voice calls and dictation (docs/plan/voice-call.md § Language). |
//! | [`registry_set_string`], [`registry_get_string`], [`registry_delete_value`], [`registry_delete_tree`] | The per-user `Run` value that starts the hub at login (under `HKEY_CURRENT_USER` only). |

#[cfg(windows)]
mod win;

#[cfg(windows)]
pub use win::*;

#[cfg(windows)]
mod toast;
#[cfg(windows)]
pub use toast::{RequestToast, ToastSound, request_toast};

#[cfg(windows)]
mod window;
#[cfg(windows)]
pub use window::{WindowGeometry, WindowRect};

#[cfg(windows)]
mod graphics;
#[cfg(windows)]
pub use graphics::{hardware_d3d_available, remote_graphics_session};

/// Process user and kernel CPU time in milliseconds for the offline benchmark.
#[cfg(all(windows, feature = "renderer-benchmark"))]
pub fn benchmark_process_cpu_ms() -> std::io::Result<f64> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: the current process pseudohandle is valid and the output slots are live.
    if unsafe { GetProcessTimes(GetCurrentProcess(), &mut creation, &mut exit, &mut kernel, &mut user) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let units = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    Ok((units(kernel) + units(user)) as f64 / 10_000.)
}
